//! Platform-neutral commands for a native, ephemeral browser pane.

/// Maximum number of live `WebKit` tabs per viewer window.
pub const MAX_BROWSER_TABS: usize = 8;

/// Viewer-local address of the bundled, network-free review notebook.
pub const BROWSER_REVIEW_URL: &str = "ev-browser://review";
/// The initial address of a new private tab.
pub const BROWSER_BLANK_URL: &str = "about:blank";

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
    /// Open a fresh blank tab or the bundled review notebook.
    Open { url: String, notebook: Option<u64> },
    /// Close the view. Its ephemeral store survives only while another
    /// member of the same notebook owns it.
    Close,
    /// Move native keyboard focus into the visible page from its tab order.
    Focus(BrowserFocusDirection),
    /// Move native keyboard focus from the browser to the host chrome.
    FocusChrome,
    /// Navigate a private tab to an explicit HTTP or HTTPS address.
    Navigate { url: String },
    /// Go to the previous page under human control.
    Back,
    /// Go to the next page under human control.
    Forward,
    /// Reload under human control.
    Reload,
    /// Revoke the local lease before restoring human input.
    TakeControl,
    /// Enable typed actions after the viewer grants a specific session access.
    ReturnToAgent,
    /// Open the shared notebook home, keeping its document if already there.
    OpenHome { request: u64 },
    /// Move within the shared notebook and issue a fresh document ID.
    History {
        request: u64,
        document: u64,
        movement: BrowserHistory,
    },
    /// Observe rendered fixture text and issue current element references.
    Snapshot { request: u64 },
    /// Read the rendered label of a previously observed control.
    Read {
        request: u64,
        target: BrowserElementRef,
    },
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
    /// Wait for an observed control to be visible with an optional exact label.
    Wait {
        request: u64,
        target: BrowserElementRef,
        text: Option<String>,
        timeout_ms: u32,
    },
    /// Pick the enabled option with this exact label in an observed select.
    Select {
        request: u64,
        target: BrowserElementRef,
        text: String,
    },
    /// Scroll the document in CSS pixels.
    Scroll {
        request: u64,
        document: u64,
        direction: BrowserDirection,
        amount: u16,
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
    /// A dispatched operation lost its visible pane before its reply.
    OutcomeUnknown,
    /// The observed condition did not match before its deadline.
    TimedOut,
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
    /// A private browser action blocked by the native host.
    Notice(BrowserNotice),
    /// Browser toolbar state kept in the viewer.
    Navigation(BrowserNavigation),
    /// The user clicked this browser's native page.
    Focused,
    /// Native Tab traversal returned from this page to the host chrome.
    FocusReturned(BrowserFocusDirection),
    /// A toolbar shortcut pressed while the browser had native focus.
    Shortcut(BrowserShortcut),
    Reply {
        request: u64,
        result: Result<BrowserReply, BrowserError>,
    },
}

/// The direction of keyboard traversal across the browser boundary.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BrowserFocusDirection {
    Forward,
    Backward,
}

/// User-facing reasons for blocking an action in a private browser tab.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BrowserNotice {
    NewWindow,
    Download,
    FilePicker,
}

/// Browser toolbar commands that belong to the viewer's chrome.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BrowserShortcut {
    Address,
    Back,
    Forward,
    Reload,
}

/// History traversal inside a shared offline browser grant.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BrowserHistory {
    Back,
    Forward,
    Reload,
}

/// The location and history controls of a browser tab.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BrowserNavigation {
    pub url: String,
    pub title: String,
    pub loading: bool,
    pub can_go_back: bool,
    pub can_go_forward: bool,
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
    Select,
}

/// Direction of a semantic page scroll.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BrowserDirection {
    Up,
    Down,
    Left,
    Right,
}

/// An observed labeled control. Field values are excluded.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BrowserControl {
    pub target: BrowserElementRef,
    pub kind: BrowserControlKind,
    pub name: String,
    /// Allowed option labels, present only for Select.
    pub options: Vec<String>,
}

/// Bounded, user-visible fixture content.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BrowserSnapshot {
    pub document: u64,
    pub url: &'static str,
    pub title: String,
    pub text: String,
    pub controls: Vec<BrowserControl>,
}

/// Result of a typed operation in the lease that dispatched it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum BrowserReply {
    Opened {
        document: u64,
    },
    Snapshot(BrowserSnapshot),
    Read {
        document: u64,
        text: String,
    },
    Changed,
    Scrolled {
        moved: bool,
    },
    Screenshot {
        png: std::sync::Arc<[u8]>,
        width: u32,
        height: u32,
    },
}
