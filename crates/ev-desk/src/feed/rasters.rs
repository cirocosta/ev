//! Workspace image reads belong to the presented feed, not its painters.

use std::collections::VecDeque;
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
const REJECTED_LIMIT: usize = 32;
static NEXT: AtomicU64 = AtomicU64::new(0);
type Answer = Result<Arc<[u8]>, RequestError>;

#[cfg(any(test, feature = "probe"))]
thread_local! {
    pub(super) static WORK_HERE: std::cell::Cell<(u64, u64)> = const { std::cell::Cell::new((0, 0)) };
}

pub(crate) struct Rasters {
    pictures: Arc<Pictures>,
    entries: Mutex<Vec<Entry>>,
    paths: Mutex<Paths>,
}

pub(super) struct Target {
    pub row: u64,
    pub url: Arc<str>,
    pub path: Arc<str>,
}

// The feed retires this cache with its reads on route, root, or epoch changes.
#[derive(Default)]
struct Paths {
    eligible: VecDeque<(Arc<str>, Arc<str>)>,
    rejected: Vec<Arc<str>>,
    rejected_hits: usize,
    new_rejected: Vec<Arc<str>>,
}

impl Paths {
    fn resolve(&mut self, root: &str, url: &Arc<str>) -> Option<Arc<str>> {
        if let Some(at) = self.eligible.iter().position(|(prior, _)| prior == url) {
            let found = self.eligible.remove(at).expect("found eligible URL");
            let path = Arc::clone(&found.1);
            self.eligible.push_back(found);
            return Some(path);
        }
        if let Some(at) = self.rejected.iter().position(|prior| prior == url) {
            // partition hits into a prefix, counting each URL only once
            if at >= self.rejected_hits {
                self.rejected.swap(at, self.rejected_hits);
                self.rejected_hits += 1;
            }
            return None;
        }
        if self.new_rejected.contains(url) {
            return None;
        }
        if let Some(path) = path(root, url) {
            if self.eligible.len() == LIMIT {
                self.eligible.pop_front();
            }
            self.eligible
                .push_back((Arc::clone(url), Arc::clone(&path)));
            Some(path)
        } else {
            if self.new_rejected.len() < REJECTED_LIMIT - self.rejected_hits {
                self.new_rejected.push(Arc::clone(url));
            }
            None
        }
    }

    fn finish_scan(&mut self) {
        // a miss must not evict a retained URL before the scan reaches it.
        // replace only unvisited entries so a different scroll window can warm.
        self.rejected.truncate(self.rejected_hits);
        self.new_rejected
            .truncate(REJECTED_LIMIT - self.rejected_hits);
        self.rejected.append(&mut self.new_rejected);
        self.rejected_hits = 0;
    }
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
            paths: Mutex::default(),
        }
    }

    pub(super) fn resolve(&self, root: &str, url: &Arc<str>) -> Option<Arc<str>> {
        self.paths.lock().resolve(root, url)
    }

    pub(super) fn contains(&self, row: u64, url: &str) -> bool {
        self.entries
            .lock()
            .iter()
            .any(|entry| entry.target.row == row && entry.target.url.as_ref() == url)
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
        *self.paths.lock() = Paths::default();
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

    fn advance_pending(
        &self,
        entries: &mut [Entry],
        session: &SessionKey,
        waker: &ev_host::Waker,
        changed: &mut Vec<u64>,
    ) {
        for entry in entries {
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
                    Err(DocumentRasterError::TooLarge | DocumentRasterError::SvgTooLarge) => {
                        State::Failed
                    }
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
    }

    pub(super) fn sync(
        &self,
        mut targets: impl Iterator<Item = Target>,
        (session, root, epoch): (&SessionKey, &Arc<str>, u64),
        (loader, route): (&DocumentImages, Option<&ev_live::DirectoryRoute>),
        waker: &ev_host::Waker,
    ) -> Vec<u64> {
        let targets: [Option<Target>; LIMIT] = std::array::from_fn(|_| targets.next());
        self.paths.lock().finish_scan();
        let mut changed = Vec::new();
        let mut entries = self.entries.lock();
        let mut at = 0;
        while at < entries.len() {
            let entry = &entries[at];
            if entry.epoch == epoch
                && &entry.root == root
                && targets
                    .iter()
                    .flatten()
                    .any(|t| t.row == entry.target.row && t.url == entry.target.url)
            {
                at += 1;
            } else {
                let entry = entries.swap_remove(at);
                changed.push(entry.target.row);
                self.retire(entry);
            }
        }
        self.advance_pending(&mut entries, session, waker, &mut changed);
        let mut available = PENDING.saturating_sub(
            entries
                .iter()
                .filter(|entry| matches!(entry.state, State::Reading(..) | State::Waiting(..)))
                .count(),
        );
        for target in targets.into_iter().flatten() {
            if available == 0 {
                break;
            }
            if entries.iter().any(|entry| entry.target.row == target.row) {
                continue;
            }
            let key = ImageKey::of(b"feed-workspace-raster")
                .derive(&[NEXT.fetch_add(1, Ordering::Relaxed)]);
            let cancel = CancellationToken::new();
            let (send, reply) = oneshot::channel();
            let wake = waker.clone();
            #[cfg(any(test, feature = "probe"))]
            WORK_HERE.with(|work| {
                let (paths, reads) = work.get();
                work.set((paths, reads + 1));
            });
            loader.load_on(
                DocumentImageRequest {
                    session: session.clone(),
                    root: Arc::clone(root),
                    document: Arc::clone(&target.path),
                    path: Arc::clone(&target.path),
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

fn path(root: &str, url: &str) -> Option<Arc<str>> {
    #[cfg(any(test, feature = "probe"))]
    WORK_HERE.with(|work| {
        let (paths, reads) = work.get();
        work.set((paths + 1, reads));
    });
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
    fn rejected_paths_do_not_displace_eligible_slots_and_clear_with_scope() {
        let rasters = Rasters::new(Arc::new(Pictures::none()));
        let hub = ev_live::Hub::new(
            Arc::new(ev_live::Firehose::new(ev_live::Params {
                sessions: 0,
                ..Default::default()
            })),
            ev_live::Wakes::new(|| {}),
            ev_live::Config::default(),
        );
        let root: Arc<str> = "/work".into();
        let session = SessionKey::new("local", "feed");
        let waker = ev_host::Waker::new(Arc::new(AtomicBool::new(false)), Arc::new(|| {}));
        let urls = (0..REJECTED_LIMIT + 2)
            .map(|n| format!("https://example.invalid/{n}.png"))
            .chain((0..=LIMIT).map(|n| format!("/work/{n}.png")))
            .map(Arc::<str>::from)
            .collect::<Vec<_>>();
        let target = |(row, url): (usize, &Arc<str>)| {
            Some(Target {
                row: row as u64,
                url: Arc::clone(url),
                path: rasters.resolve(&root, url)?,
            })
        };
        // Prepopulate failed reads so sync checks admission without dispatching.
        for item in urls.iter().enumerate().skip(REJECTED_LIMIT + 2) {
            rasters.entries.lock().push(Entry {
                target: target(item).unwrap(),
                root: Arc::clone(&root),
                epoch: 0,
                key: ImageKey(0),
                state: State::Failed,
            });
        }
        let sync = |urls: &[Arc<str>]| {
            rasters.sync(
                urls.iter().enumerate().filter_map(target),
                (&session, &root, 0),
                (&hub.document_images(), None),
                &waker,
            )
        };
        assert_eq!(
            sync(&urls),
            [urls.len() as u64 - 1],
            "only the ninth eligible row is retired",
        );
        let sync_unchanged = |urls: &[Arc<str>]| {
            WORK_HERE.with(|work| work.set((0, 0)));
            assert_eq!(sync(urls), Vec::<u64>::new());
            assert_eq!(rasters.entries.lock().len(), LIMIT);
            assert_eq!(rasters.paths.lock().rejected.len(), REJECTED_LIMIT);
            WORK_HERE.with(std::cell::Cell::get)
        };
        for _ in 0..2 {
            assert_eq!(
                sync_unchanged(&urls),
                (2, 0),
                "only the two overflow rejects should resolve again",
            );
        }
        let mut scrolled = urls.clone();
        for (n, url) in scrolled[..REJECTED_LIMIT + 2].iter_mut().enumerate() {
            *url = format!("https://example.invalid/scrolled/{n}.png").into();
        }
        assert_eq!(sync_unchanged(&scrolled), ((REJECTED_LIMIT + 2) as u64, 0));
        assert_eq!(
            sync_unchanged(&scrolled),
            (2, 0),
            "the new scroll window should warm the rejection cache",
        );
        scrolled[..REJECTED_LIMIT + 2].rotate_right(2);
        assert_eq!(
            sync_unchanged(&scrolled),
            (2, 0),
            "early misses must not evict hits later in the scan",
        );
        let rejected: Arc<str> = "/other/now-valid.png".into();
        assert!(rasters.resolve(&root, &rejected).is_none());
        rasters.clear();
        assert!(
            rasters
                .resolve("/other", &urls[REJECTED_LIMIT + 2])
                .is_none()
        );
        assert_eq!(
            rasters.resolve("/other", &rejected).as_deref(),
            Some("now-valid.png")
        );
    }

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
        let target = |row| {
            let url: Arc<str> = format!("image-{row}.png").into();
            Target {
                row,
                path: Arc::clone(&url),
                url,
            }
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
                (1..=count).map(target),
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
