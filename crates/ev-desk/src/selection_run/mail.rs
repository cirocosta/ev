//! One hidden file completion during the native selection fixture.

use std::sync::{Arc, OnceLock};

use ev_host::mac::{PointerReceipt, measurement_now};
use ev_host::{PointerKind, Time};
use ev_live::directory::DirectoryUpdate;
use ev_live::{Batch, BoxFuture, FileReadError, Firehose, RequestError, SessionKey, Source};
use ev_protocol::FileContent;
use ev_ui::selection_measure::Report;
use parking_lot::Mutex;
use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;

use crate::app::{Desk, Setup};
use crate::document::Phase;
use crate::file_tabs::FileTab;
use crate::meter::FrameSample;
use crate::panes::{Pane, Resource};

use super::fail;

const PATH: &str = "native-selection-mail.txt";
const VERSION: &str = "native-selection-mail-1";
const LINE: &str = "The large text reply arrives while both feeds are live.\n";
const LINES: usize = 18_000;
const BYTES: usize = LINE.len() * LINES - 1;

struct FileSource {
    firehose: Arc<Firehose>,
    session: SessionKey,
    reply: Mutex<Option<oneshot::Receiver<FileContent>>>,
}

impl Source for FileSource {
    fn follow(
        &self,
        session: SessionKey,
        after: u64,
        cancel: CancellationToken,
        out: mpsc::Sender<Batch>,
    ) -> BoxFuture<'static, ()> {
        self.firehose.follow(session, after, cancel, out)
    }

    fn watch(
        &self,
        cancel: CancellationToken,
        out: mpsc::Sender<DirectoryUpdate>,
    ) -> BoxFuture<'static, ()> {
        self.firehose.watch(cancel, out)
    }

    fn blob(
        &self,
        session: SessionKey,
        reference: Arc<str>,
    ) -> BoxFuture<'static, Result<Arc<[u8]>, RequestError>> {
        self.firehose.blob(session, reference)
    }

    fn read_file(
        &self,
        session: SessionKey,
        path: String,
    ) -> BoxFuture<'static, Result<FileContent, FileReadError>> {
        if session != self.session || path != PATH {
            return self.firehose.read_file(session, path);
        }
        let reply = self.reply.lock().take();
        Box::pin(async move {
            let reply = reply.ok_or_else(|| RequestError::new("repeated fixture file request"))?;
            Ok(reply
                .await
                .map_err(|_| RequestError::new("fixture file reply cancelled"))?)
        })
    }
}

pub(super) struct Release {
    reply: oneshot::Sender<FileContent>,
    payload: FileContent,
    sent: Arc<OnceLock<Time>>,
}

impl Release {
    pub(super) fn send(self) {
        let stamp = measurement_now();
        if self.reply.send(self.payload).is_err() {
            fail("hidden file read cancelled before release");
        }
        self.sent.set(stamp).expect("one file release");
    }
}

struct Adoption {
    loading: Time,
    ready: Time,
    sample: FrameSample,
}

pub(super) struct Trial {
    session: SessionKey,
    deliver: bool,
    release: Option<Release>,
    sent: Arc<OnceLock<Time>>,
    file: Option<(u64, u64)>,
    loading: Option<Time>,
    adoption: Option<Adoption>,
}

impl Trial {
    pub(super) fn configure(setup: &mut Setup, firehose: &Arc<Firehose>) -> Option<Self> {
        let deliver = match std::env::var("EV_DESK_SELECTION_MAIL").as_deref() {
            Err(std::env::VarError::NotPresent) => return None,
            Ok("hold") => false,
            Ok("deliver") => true,
            _ => fail("EV_DESK_SELECTION_MAIL expects hold or deliver"),
        };
        let session = firehose.key(0).expect("left fixture session").clone();
        let (reply, receive) = oneshot::channel();
        let mut content = LINE.repeat(LINES);
        content.pop();
        let payload = FileContent {
            path: PATH.into(),
            content,
            version: VERSION.into(),
            git_head: None,
        };
        setup.source = Arc::new(FileSource {
            firehose: Arc::clone(firehose),
            session: session.clone(),
            reply: Mutex::new(Some(receive)),
        });
        let sent = Arc::new(OnceLock::new());
        Some(Self {
            session,
            deliver,
            release: Some(Release {
                reply,
                payload,
                sent: Arc::clone(&sent),
            }),
            sent,
            file: None,
            loading: None,
            adoption: None,
        })
    }

    /// Opens the file through the normal host and returns to the session
    /// before the frame declares the pane.
    pub(super) fn stage(&mut self, desk: &mut Desk) {
        let left = Resource::Session(desk.tabs.get(0).expect("left tab").serial);
        let pane = desk.panes().placement(left).expect("left pane");
        desk.open_workspace_file(&self.session, PATH, 1);
        desk.activate_tab(0);
        let tab = desk
            .views
            .file_iter()
            .find(|tab| tab.identity.path == PATH)
            .unwrap_or_else(|| fail("hidden fixture file did not open"));
        let resource = Resource::View(tab.serial);
        if desk.panes().placement(resource) != Some(pane)
            || desk.panes().pane(pane).and_then(Pane::selected) != Some(left)
            || tab.host.phase() != &Phase::Loading
            || tab.host.newest_ticket() == 0
        {
            fail("fixture file must start loading in the left pane, hidden behind its session");
        }
        self.file = Some((tab.serial, tab.host.newest_ticket()));
    }

    pub(super) fn release(&mut self) -> Option<Release> {
        if self.deliver {
            self.release.take()
        } else {
            None
        }
    }

    pub(super) fn observe(&mut self, desk: &Desk, sample: FrameSample) {
        let host = &self.checked_file(desk).host;
        let observed = measurement_now();
        match host.phase() {
            Phase::Loading => self.loading = Some(observed),
            Phase::Ready if self.adoption.is_none() => {
                let editor = host.editor();
                if editor.files.version.as_deref() != Some(VERSION)
                    || editor.document().buffer().len() != BYTES
                {
                    fail("hidden file adopted the wrong version or byte count");
                }
                let loading = self
                    .loading
                    .unwrap_or_else(|| fail("file ready before a timed Loading observation"));
                self.adoption = Some(Adoption {
                    loading,
                    ready: observed,
                    sample,
                });
            }
            Phase::Ready => {}
            phase => fail(&format!("hidden file unexpectedly entered {phase:?}")),
        }
    }

    fn checked_file<'a>(&self, desk: &'a Desk) -> &'a FileTab {
        let (serial, ticket) = self.file.expect("staged file");
        let tab = desk
            .views
            .file(serial)
            .unwrap_or_else(|| fail("hidden file closed"));
        if desk.resource_visible(Resource::View(serial)) || tab.host.newest_ticket() != ticket {
            fail("hidden file visibility or request ticket changed during the drag");
        }
        tab
    }

    pub(super) fn verify_final(&self, desk: &Desk) {
        let expected = if self.deliver {
            Phase::Ready
        } else {
            Phase::Loading
        };
        if self.checked_file(desk).host.phase() != &expected {
            fail(&format!("hidden file did not finish in {expected:?}"));
        }
    }

    pub(super) fn report(&self, receipts: &[PointerReceipt], trace: Option<&Report>) {
        let (_, ticket) = self.file.expect("staged file");
        if !self.deliver {
            if self.adoption.is_some() || self.sent.get().is_some() || self.loading.is_none() {
                fail("held file did not stay Loading through the drag");
            }
            println!("hidden file held ticket={ticket} state=Loading");
            return;
        }
        let sent = *self
            .sent
            .get()
            .unwrap_or_else(|| fail("hidden file was not released"));
        let result = self
            .adoption
            .as_ref()
            .unwrap_or_else(|| fail("hidden file did not become Ready"));
        let lower = result.loading.max(sent);
        if lower >= result.ready {
            fail("file release and adoption timestamps are out of order");
        }
        if let Some(trace) = trace {
            let mut moves = trace
                .applied
                .iter()
                .filter(|input| input.changed && input.pointer.kind == PointerKind::Moved)
                .filter_map(|input| input.at);
            if !moves.any(|at| at <= lower) || !moves.any(|at| result.ready <= at) {
                fail("applied selection moves did not bracket file adoption");
            }
        } else {
            let moves = &receipts[1..receipts.len() - 1];
            if !moves.iter().any(|r| r.returned <= lower)
                || !moves.iter().any(|r| result.ready <= r.entered)
            {
                fail("native drag callbacks did not bracket file adoption");
            }
        }
        let down = receipts[0].sent;
        println!(
            "hidden file delivered ticket={ticket} version={VERSION} bytes={BYTES} sent_ns={} adopted_between_ns={}..{}",
            (sent - down).as_nanos(),
            (lower - down).as_nanos(),
            (result.ready - down).as_nanos()
        );
        println!(
            "file adopting frame phases_before_render_ns={} render_ns={} allocations={}",
            result.sample.cpu, result.sample.present, result.sample.allocs
        );
    }
}
