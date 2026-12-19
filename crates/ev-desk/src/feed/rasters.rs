//! Workspace image reads belong to the presented feed, not its painters.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use ev_draw::image::{ImageKey, ImageState};
use ev_live::{DocumentImageRequest, DocumentImages, RequestError, SessionKey};
use parking_lot::Mutex;
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

use crate::pictures::Pictures;

pub(super) const LIMIT: usize = 8;
const PENDING: usize = 2;
static NEXT: AtomicU64 = AtomicU64::new(0);
type Answer = Result<Arc<[u8]>, RequestError>;

pub(crate) struct Rasters {
    pictures: Arc<Pictures>,
    entries: Mutex<Vec<Entry>>,
}

pub(super) struct Target {
    pub row: u64,
    pub url: Arc<str>,
}

struct Entry {
    target: Target,
    root: Arc<str>,
    epoch: u64,
    key: ImageKey,
    state: State,
}

enum State {
    Reading(CancellationToken, oneshot::Receiver<Answer>),
    Decoding,
    Ready,
    Failed,
}

impl Rasters {
    pub(super) fn new(pictures: Arc<Pictures>) -> Self {
        Self {
            pictures,
            entries: Mutex::default(),
        }
    }

    pub(super) fn ready(&self, id: u64, url: &str) -> Option<ImageKey> {
        self.entries
            .lock()
            .iter()
            .find(|entry| {
                entry.target.row == id
                    && entry.target.url.as_ref() == url
                    && matches!(entry.state, State::Ready)
            })
            .map(|entry| entry.key)
    }

    pub(super) fn needs_frame(&self, reported: impl Fn(u64) -> bool) -> bool {
        self.entries.lock().iter().any(|entry| match &entry.state {
            State::Reading(_, reply) => !reply.is_empty() || reply.is_terminated(),
            State::Decoding => reported(entry.key.0),
            State::Ready | State::Failed => false,
        })
    }

    pub(super) fn scope_matches(&self, root: &str, epoch: u64) -> bool {
        self.entries
            .lock()
            .iter()
            .all(|entry| entry.root.as_ref() == root && entry.epoch == epoch)
    }

    pub(super) fn clear(&self) -> Vec<u64> {
        std::mem::take(&mut *self.entries.lock())
            .into_iter()
            .map(|entry| {
                let row = entry.target.row;
                self.retire(entry);
                row
            })
            .collect()
    }

    fn retire(&self, entry: Entry) {
        match entry.state {
            State::Reading(cancel, _) => cancel.cancel(),
            State::Decoding | State::Ready => self.pictures.forget_document_raster(entry.key),
            State::Failed => {}
        }
    }

    pub(super) fn sync(
        &self,
        targets: Vec<Target>,
        (session, root, epoch): (&SessionKey, &Arc<str>, u64),
        (loader, route): (&DocumentImages, Option<&ev_live::DirectoryRoute>),
        waker: &ev_host::Waker,
    ) -> Vec<u64> {
        let mut changed = Vec::new();
        let mut entries = self.entries.lock();
        let mut at = 0;
        while at < entries.len() {
            let entry = &entries[at];
            if entry.epoch == epoch
                && &entry.root == root
                && targets
                    .iter()
                    .any(|t| t.row == entry.target.row && t.url == entry.target.url)
            {
                at += 1;
            } else {
                let entry = entries.swap_remove(at);
                changed.push(entry.target.row);
                self.retire(entry);
            }
        }
        for entry in entries.iter_mut() {
            if let State::Reading(_, reply) = &mut entry.state {
                entry.state = match reply.try_recv() {
                    Ok(Ok(bytes))
                        if self
                            .pictures
                            .document_raster(entry.key, Arc::clone(&bytes), session)
                            .is_ok() =>
                    {
                        State::Decoding
                    }
                    Err(oneshot::error::TryRecvError::Empty) => continue,
                    _ => State::Failed,
                };
            }
            if matches!(entry.state, State::Decoding) {
                match self.pictures.store().peek(entry.key) {
                    ImageState::Ready(_) => {
                        entry.state = State::Ready;
                        changed.push(entry.target.row);
                    }
                    ImageState::Failed(_) => {
                        self.pictures.forget_document_raster(entry.key);
                        entry.state = State::Failed;
                    }
                    ImageState::Pending { .. } => {}
                }
            }
        }
        let mut available = PENDING.saturating_sub(
            entries
                .iter()
                .filter(|entry| matches!(entry.state, State::Reading(..)))
                .count(),
        );
        for target in targets {
            if available == 0 {
                break;
            }
            if entries.iter().any(|entry| entry.target.row == target.row) {
                continue;
            }
            let Some(path) = path(root, &target.url) else {
                continue;
            };
            let key = ImageKey::of(b"feed-workspace-raster")
                .derive(&[NEXT.fetch_add(1, Ordering::Relaxed)]);
            let cancel = CancellationToken::new();
            let (send, reply) = oneshot::channel();
            let wake = waker.clone();
            loader.load_on(
                DocumentImageRequest {
                    session: session.clone(),
                    root: Arc::clone(root),
                    document: Arc::clone(&path),
                    path,
                },
                route.cloned(),
                cancel.clone(),
                move |answer| {
                    if send.send(answer).is_ok() {
                        wake.wake();
                    }
                },
            );
            entries.push(Entry {
                target,
                root: Arc::clone(root),
                epoch,
                key,
                state: State::Reading(cancel, reply),
            });
            available -= 1;
        }
        changed
    }
}

impl Drop for Rasters {
    fn drop(&mut self) {
        for entry in std::mem::take(self.entries.get_mut()) {
            self.retire(entry);
        }
    }
}

pub(super) fn path(root: &str, url: &str) -> Option<Arc<str>> {
    // Markdown is a URL, not a literal filename. Resolve within the
    // workspace without issuing passive network requests.
    let url = url.split(['?', '#']).next()?;
    let path = url
        .split('/')
        .filter(|part| *part != ".")
        .map(|part| {
            let part = crate::md_preview::images::decoded(part)?;
            (!part.contains('/')).then_some(part)
        })
        .collect::<Option<Vec<_>>>()?
        .join("/");
    crate::file_tabs::raster_path(root, &path)
}
