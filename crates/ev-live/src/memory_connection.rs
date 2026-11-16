//! A memory watch's endpoint, pinned for its listing, stream and writes.

use std::sync::Arc;

use crate::{BoxFuture, MemoryAnswer, MemoryRequest, RequestError, Source};

#[derive(Clone, PartialEq, Eq)]
struct Identity {
    origin: usize,
    machine: Arc<str>,
    generation: Option<u64>,
}

/// A bound memory endpoint. Its opaque identity compares actual routes;
/// its requests never look up a different transport mid-operation.
pub struct MemoryConnection {
    identity: Identity,
    endpoint: Arc<dyn Endpoint>,
}

impl std::fmt::Debug for MemoryConnection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MemoryConnection")
            .field("machine", &self.identity.machine)
            .finish_non_exhaustive()
    }
}

pub(crate) trait Endpoint: Send + Sync {
    fn request(
        &self,
        request: MemoryRequest,
    ) -> BoxFuture<'static, Result<MemoryAnswer, RequestError>>;
    fn watch(
        &self,
        after: u64,
        out: tokio::sync::mpsc::UnboundedSender<ev_protocol::Version>,
    ) -> BoxFuture<'static, Result<(), RequestError>>;
}

struct Delegate<S: Source + ?Sized> {
    source: Arc<S>,
    machine: Arc<str>,
}

impl<S: Source + ?Sized> Endpoint for Delegate<S> {
    fn request(
        &self,
        request: MemoryRequest,
    ) -> BoxFuture<'static, Result<MemoryAnswer, RequestError>> {
        self.source.memory(Arc::clone(&self.machine), request)
    }

    fn watch(
        &self,
        after: u64,
        out: tokio::sync::mpsc::UnboundedSender<ev_protocol::Version>,
    ) -> BoxFuture<'static, Result<(), RequestError>> {
        self.source
            .watch_memory(Arc::clone(&self.machine), after, out)
    }
}

impl MemoryConnection {
    /// Binds a synthetic backend whose route is fixed. Keep the backend
    /// Arc stable across binds; a different backend has a new identity.
    /// The source must not retain the capability it returns.
    pub fn from_source<S: Source + ?Sized>(source: Arc<S>, machine: Arc<str>) -> Self {
        let origin = Arc::as_ptr(&source).cast::<()>() as usize;
        Self {
            identity: Identity {
                origin,
                machine: Arc::clone(&machine),
                generation: None,
            },
            endpoint: Arc::new(Delegate { source, machine }),
        }
    }

    /// The endpoint owns the source origin so its address cannot be
    /// reused while this identity is alive.
    pub(crate) fn bound(
        origin: usize,
        machine: Arc<str>,
        generation: u64,
        endpoint: Arc<dyn Endpoint>,
    ) -> Self {
        Self {
            identity: Identity {
                origin,
                machine,
                generation: Some(generation),
            },
            endpoint,
        }
    }

    pub fn same_route(&self, other: &Self) -> bool {
        self.identity == other.identity
    }

    pub(crate) fn request(
        &self,
        request: MemoryRequest,
    ) -> BoxFuture<'static, Result<MemoryAnswer, RequestError>> {
        self.endpoint.request(request)
    }

    pub(crate) fn watch(
        &self,
        after: u64,
        out: tokio::sync::mpsc::UnboundedSender<ev_protocol::Version>,
    ) -> BoxFuture<'static, Result<(), RequestError>> {
        self.endpoint.watch(after, out)
    }
}
