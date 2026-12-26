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
        incarnation: None,
        key: SessionKey::new("alpha", id),
        title: format!("title of {id}").into(),
        status: SessionStatus::Idle,
        updated_ms,
        parent: parent.map(|p| SessionKey::new("alpha", p)),
        depth: 0,
        cwd: "/w".into(),
        activity: "".into(),
        last_turn: Some(ev_live::LastTurn {
            time_ms: updated_ms,
            end: ev_live::TurnEnd::Done,
            error: None,
        }),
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
        self.fixture.bus()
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

    crate::common::forward_fixture_commands!();

    fn request_labels(
        &self,
        session: SessionKey,
        edit: ev_protocol::session_labels::SetLabels,
        route: ev_live::DirectoryRoute,
    ) -> ev_live::BoxFuture<
        'static,
        Result<ev_protocol::session_labels::Receipt, ev_live::RequestError>,
    > {
        self.fixture.request_labels(session, edit, route)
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
        watch_updates(vec![first], Arc::clone(&self.later), cancel, out)
    }
}

pub fn watch_updates(
    first: Vec<DirectoryUpdate>,
    later: Arc<Mutex<Vec<DirectoryUpdate>>>,
    cancel: tokio_util::sync::CancellationToken,
    out: tokio::sync::mpsc::Sender<DirectoryUpdate>,
) -> ev_live::BoxFuture<'static, ()> {
    Box::pin(async move {
        for update in first {
            let _ = out.send(update).await;
        }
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

/// The ids of the rows the sidebar shows.
pub fn sidebar_ids(rig: &mut super::Rig) -> Vec<String> {
    let side = rig.desk().sidebar();
    (0..side.len())
        .filter_map(|at| side.row(at))
        .map(|row| row.summary.key.id.to_string())
        .collect()
}

pub fn watch_listings<const N: usize>(
    listings: [(&'static str, Vec<Summary>); N],
    cancel: tokio_util::sync::CancellationToken,
    out: tokio::sync::mpsc::Sender<DirectoryUpdate>,
) -> ev_live::BoxFuture<'static, ()> {
    Box::pin(async move {
        for (machine, sessions) in listings {
            let _ = out
                .send(DirectoryUpdate::Listing {
                    machine: machine.into(),
                    sessions,
                })
                .await;
        }
        cancel.cancelled().await;
    })
}
