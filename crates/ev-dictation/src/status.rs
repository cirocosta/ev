//! What the menu bar and the overlay show.

/// The lifecycle the coordinator reports. The overlay maps it to its own
/// states; the menu bar renders it directly.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Status {
    Idle,
    Starting,
    Listening,
    Transcribing,
    Error(String),
}

impl Status {
    /// The menu bar line, and the tooltip behind it.
    pub(crate) fn line(&self) -> &str {
        match self {
            Self::Idle => "Hold left Option + Space to dictate",
            Self::Starting => "Starting microphone...",
            Self::Listening => "Listening...",
            Self::Transcribing => "Transcribing...",
            Self::Error(error) => error,
        }
    }
}
