//! A source that lists sessions in the sidebar, as a server does, and
//! serves the fixture's journal, commands, folders and files for any of
//! them: a window with rows to look at and a session that can open files.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use ev_live::{DirectoryUpdate, SessionKey, SessionStatus, Source, Summary};

use super::{Bus, Fixture};

/// An idle session of machine `alpha`, a child of `parent` if one is
/// named.
pub fn summary(id: &str, parent: Option<&str>, updated_ms: i64) -> Summary {
    Summary {
        key: SessionKey::new("alpha", id),
        title: format!("title of {id}").into(),
        status: SessionStatus::Idle,
        updated_ms,
        parent: parent.map(|p| SessionKey::new("alpha", p)),
        depth: 0,
        cwd: "/w".into(),
        activity: "".into(),
        last_turn: None,
        project: None,
        extra: None,
    }
}

/// The directory: `sessions` first, then what the test pushes on `later`.
pub struct Listed {
    pub sessions: Vec<Summary>,
    pub later: Arc<Mutex<Vec<DirectoryUpdate>>>,
    pub fixture: Fixture,
}

impl Listed {
    /// `sessions` over the fixture of `journal`.
    pub fn new(sessions: Vec<Summary>, journal: &str) -> Self {
        Self {
            sessions,
            later: Arc::default(),
            fixture: Fixture::parse(journal),
        }
    }

    /// The handles of the fixture's commands, folders and files.
    pub fn bus(&self) -> Bus {
        let f = &self.fixture;
        Bus {
            forks: Arc::clone(&f.forks),
            hold: Arc::clone(&f.hold),
            stall: Arc::clone(&f.stall),
            commands: Arc::clone(&f.commands),
            entered: Arc::clone(&f.entered),
            refusals: Arc::clone(&f.refusals),
            title_receipt: Arc::clone(&f.title_receipt),
            plan_receipt: Arc::clone(&f.plan_receipt),
            plan_queue_error: Arc::clone(&f.plan_queue_error),
            later: Arc::clone(&f.later),
            blobs: Arc::clone(&f.blobs),
            facts: Arc::clone(&f.facts),
            dirs: Arc::clone(&f.dirs),
            dir_polled: Arc::clone(&f.dir_polled),
            status_paths: Arc::clone(&f.status_paths),
            files: Arc::clone(&f.files),
            retired_file_session: Arc::clone(&f.retired_file_session),
            git: Arc::clone(&f.git),
            uploaded: Arc::clone(&f.uploaded),
            upload_entered: Arc::clone(&f.upload_entered),
            upload_hold: Arc::clone(&f.upload_hold),
            upload_refusals: Arc::clone(&f.upload_refusals),
            upload_refusals_named: Arc::clone(&f.upload_refusals_named),
            host: Arc::clone(&f.host),
        }
    }
}

impl Source for Listed {
    fn follow(
        &self,
        session: SessionKey,
        after: u64,
        cancel: tokio_util::sync::CancellationToken,
        out: tokio::sync::mpsc::Sender<ev_live::Batch>,
    ) -> ev_live::BoxFuture<'static, ()> {
        self.fixture.follow(session, after, cancel, out)
    }

    fn request(
        &self,
        session: SessionKey,
        command: ev_live::Command,
    ) -> ev_live::BoxFuture<'static, Result<(), ev_live::RequestError>> {
        self.fixture.request(session, command)
    }

    fn models(
        &self,
        machine: Arc<str>,
    ) -> ev_live::BoxFuture<'static, Result<ev_live::Models, ev_live::RequestError>> {
        self.fixture.models(machine)
    }

    fn list_dir(
        &self,
        session: SessionKey,
        path: String,
    ) -> ev_live::BoxFuture<'static, Result<ev_live::DirectoryListing, ev_live::RequestError>> {
        self.fixture.list_dir(session, path)
    }

    fn read_file(
        &self,
        session: SessionKey,
        path: String,
    ) -> ev_live::BoxFuture<'static, Result<ev_live::FileContent, ev_live::FileReadError>> {
        self.fixture.read_file(session, path)
    }

    fn save_file(
        &self,
        session: SessionKey,
        file: ev_live::FileContent,
    ) -> ev_live::BoxFuture<'static, Result<ev_live::FileContent, ev_live::SaveError>> {
        self.fixture.save_file(session, file)
    }

    fn watch(
        &self,
        cancel: tokio_util::sync::CancellationToken,
        out: tokio::sync::mpsc::Sender<DirectoryUpdate>,
    ) -> ev_live::BoxFuture<'static, ()> {
        let first = DirectoryUpdate::Listing {
            machine: "alpha".into(),
            sessions: self.sessions.clone(),
        };
        let later = Arc::clone(&self.later);
        Box::pin(async move {
            let _ = out.send(first).await;
            loop {
                tokio::select! {
                    () = cancel.cancelled() => return,
                    () = tokio::time::sleep(Duration::from_millis(5)) => {}
                }
                let more: Vec<_> = std::mem::take(&mut *later.lock().expect("later"));
                for update in more {
                    let _ = out.send(update).await;
                }
            }
        })
    }
}
