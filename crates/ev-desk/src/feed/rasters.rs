//! Workspace image reads belong to the presented feed, not its painters.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use ev_draw::image::{ImageKey, ImageState};
use ev_live::{DocumentImageRequest, DocumentImages, RequestError, SessionKey};
use parking_lot::Mutex;
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

use crate::pictures::{DocumentRasterError, Pictures};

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
    Waiting(Arc<[u8]>, u64),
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
            State::Waiting(_, release) => *release != self.pictures.document_release(),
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
            State::Waiting(..) | State::Failed => {}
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
            let bytes = match &mut entry.state {
                State::Reading(_, reply) => match reply.try_recv() {
                    Ok(Ok(bytes)) => Some(bytes),
                    Err(oneshot::error::TryRecvError::Empty) => continue,
                    _ => {
                        entry.state = State::Failed;
                        continue;
                    }
                },
                State::Waiting(bytes, release) => {
                    if *release == self.pictures.document_release() {
                        continue;
                    }
                    Some(Arc::clone(bytes))
                }
                _ => None,
            };
            if let Some(bytes) = bytes {
                entry.state = match self.pictures.document_raster(
                    entry.key,
                    Arc::clone(&bytes),
                    session,
                    Some(waker),
                ) {
                    Ok(()) => State::Decoding,
                    Err(DocumentRasterError::Capacity(release)) => State::Waiting(bytes, release),
                    Err(DocumentRasterError::TooLarge) => State::Failed,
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
                .filter(|entry| matches!(entry.state, State::Reading(..) | State::Waiting(..)))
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicBool;
    use std::time::Duration;

    #[test]
    fn visible_rasters_resume_after_encoded_capacity_is_released() {
        let pictures = Arc::new(Pictures::none());
        let rasters = Rasters::new(Arc::clone(&pictures));
        let session = SessionKey::new("local", "feed");
        let root: Arc<str> = "/workspace".into();
        let timeout = Duration::from_secs(10);
        // these registered documents keep all 32 MiB charged even after decode fails
        let filler: Arc<[u8]> = vec![0; 8 << 20].into();
        let reserved = [ImageKey(1), ImageKey(2), ImageKey(3), ImageKey(4)];
        for key in reserved {
            pictures
                .document_raster(key, Arc::clone(&filler), &session, None)
                .unwrap();
        }
        assert!(pictures.store().wait_idle(timeout));

        let hub = ev_live::Hub::new(
            Arc::new(ev_live::Firehose::new(ev_live::Params {
                sessions: 0,
                ..Default::default()
            })),
            ev_live::Wakes::new(|| {}),
            ev_live::Config::default(),
        );
        let woken = Arc::new(AtomicBool::new(false));
        let waker = ev_host::Waker::new(Arc::clone(&woken), Arc::new(|| {}));
        let target = |row| Target {
            row,
            url: format!("image-{row}.png").into(),
        };
        let png: Arc<[u8]> = tiny_skia::Pixmap::new(2, 1)
            .unwrap()
            .encode_png()
            .unwrap()
            .into();
        for row in 1..=2 {
            let (send, reply) = oneshot::channel();
            send.send(Ok(Arc::clone(&png))).unwrap();
            rasters.entries.lock().push(Entry {
                target: target(row),
                root: Arc::clone(&root),
                epoch: 0,
                key: ImageKey(10 + row),
                state: State::Reading(CancellationToken::new(), reply),
            });
        }
        let sync = |count| {
            rasters.sync(
                (1..=count).map(target).collect(),
                (&session, &root, 0),
                (&hub.document_images(), None),
                &waker,
            )
        };
        sync(3);
        assert_eq!(
            rasters.entries.lock().len(),
            PENDING,
            "do not start a third read"
        );
        assert!(!rasters.needs_frame(|_| false), "do not spin while full");
        pictures.forget_document_raster(reserved[0]);
        assert!(
            woken.swap(false, Ordering::AcqRel) && rasters.needs_frame(|_| false),
            "releasing encoded bytes must schedule a frame without input or a decode completion"
        );
        sync(3);
        assert!(pictures.store().wait_idle(timeout));
        sync(3);
        for row in 1..=2 {
            assert_eq!(
                rasters.ready(row, &target(row).url),
                Some(ImageKey(10 + row))
            );
        }
    }
}
