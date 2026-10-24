//! Subscription WebRTC media and sideband control, independent of audio devices.
mod media;
mod protocol;
mod session;
pub use crate::transcription::Credentials;
pub use protocol::{
    Config, Event, TokenSource, call_request, parse_event, resolve_voice, validate_message,
};
pub use session::Session;

pub(crate) use session::credentials;
