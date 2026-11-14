//! Where data comes from: the trait the hub reads sessions and the
//! directory through.
//!
//! Contract: a source streams batches into a bounded channel, so a slow
//! folder slows the source (back-pressure) and nothing queues without
//! bound. It runs until its `CancellationToken` fires and then returns
//! promptly. Reconnecting is the source's job: it reports `Lost` and
//! `Connected` and the folder follows. The production source over
//! `ev-client` and the synthetic `firehose` both implement it.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use ev_protocol::Event;
use tokio::sync::mpsc::Sender;
use tokio_util::sync::CancellationToken;

use crate::directory::{DirectoryUpdate, SessionKey};

/// A boxed future, so `Source` can be used as `Arc<dyn Source>`.
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// What a followed session's stream reports.
#[derive(Clone, Debug, PartialEq)]
pub enum Signal {
    /// A connection came up; the replay of missed events follows and ends
    /// with a `live` frame.
    Connected,
    /// The connection dropped; the source reconnects.
    Lost(Arc<str>),
    /// The server no longer has the events after the last sequence: drop
    /// everything, the replay starts from zero.
    Reset,
    /// The session does not exist.
    Missing,
    /// A persisted event or a live frame.
    Event(Box<Event>),
    /// A persisted event that could not be decoded, with why; the stream
    /// moves past it.
    Unreadable(u64, Arc<str>),
    /// The server's keep-alive on a quiet stream.
    KeepAlive,
}

impl From<ev_client::Signal> for Signal {
    fn from(signal: ev_client::Signal) -> Self {
        match signal {
            ev_client::Signal::Connected => Self::Connected,
            ev_client::Signal::Lost(why) => Self::Lost(why.into()),
            ev_client::Signal::Reset => Self::Reset,
            ev_client::Signal::Event(event) => Self::Event(event),
            ev_client::Signal::KeepAlive => Self::KeepAlive,
            ev_client::Signal::Unreadable(seq, why) => Self::Unreadable(seq, why.into()),
        }
    }
}

/// A source of sessions and of the directory.
pub trait Source: Send + Sync + 'static {
    /// Streams one session from `after`: batches of signals, until
    /// cancelled. Reconnection is the source's job. Sending awaits when
    /// the folder is behind.
    fn follow(
        &self,
        session: SessionKey,
        after: u64,
        cancel: CancellationToken,
        out: Sender<Vec<Signal>>,
    ) -> BoxFuture<'static, ()>;

    /// Streams directory changes: full listings and/or deltas, until
    /// cancelled.
    fn watch(
        &self,
        cancel: CancellationToken,
        out: Sender<DirectoryUpdate>,
    ) -> BoxFuture<'static, ()>;
}
