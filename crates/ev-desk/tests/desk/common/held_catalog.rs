//! a paused Home whose beta catalog answer waits for an explicit release.

use std::sync::{Arc, Mutex};

use ev_live::{BoxFuture, Firehose, Source};
use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;

use super::{Rig, calm, wakes::Notifications};

struct HeldCatalog {
    firehose: Arc<Firehose>,
    beta: Mutex<Option<oneshot::Receiver<()>>>,
}

impl Source for HeldCatalog {
    fn follow(
        &self,
        session: ev_live::SessionKey,
        after: u64,
        cancel: CancellationToken,
        out: mpsc::Sender<ev_live::Batch>,
    ) -> BoxFuture<'static, ()> {
        self.firehose.follow(session, after, cancel, out)
    }

    fn watch(
        &self,
        cancel: CancellationToken,
        out: mpsc::Sender<ev_live::DirectoryUpdate>,
    ) -> BoxFuture<'static, ()> {
        self.firehose.watch(cancel, out)
    }

    fn models(
        &self,
        machine: Arc<str>,
    ) -> BoxFuture<'static, Result<ev_live::Models, ev_live::RequestError>> {
        self.firehose.models(machine)
    }

    fn info(
        &self,
        machine: Arc<str>,
    ) -> BoxFuture<'static, Result<ev_client::Info, ev_live::RequestError>> {
        self.firehose.info(machine)
    }

    fn providers(
        &self,
        machine: Arc<str>,
        request: ev_live::ProviderRequest,
    ) -> BoxFuture<'static, Result<ev_live::Providers, ev_live::ProviderError>> {
        self.firehose.providers(machine, request)
    }

    fn work_projects(
        &self,
        machine: Arc<str>,
    ) -> BoxFuture<'static, Result<Vec<ev_live::WorkProject>, ev_live::RequestError>> {
        let answer = self.firehose.work_projects(Arc::clone(&machine));
        let held = (machine.as_ref() == "beta").then(|| {
            self.beta
                .lock()
                .expect("beta gate")
                .take()
                .expect("one ask")
        });
        Box::pin(async move {
            if let Some(held) = held {
                let _ = held.await;
            }
            answer.await
        })
    }
}

/// the old readiness and warm-up can finish while beta still owes its
/// answer. no source answer can cross the gate until the caller releases it.
pub fn home() -> (Rig, oneshot::Sender<()>, Notifications) {
    let (mut setup, firehose) = ev_desk::showcase::setup(calm(), 0);
    setup.restored.sidebar_open = true;
    firehose.pause_live();
    let (release, beta) = oneshot::channel();
    setup.source = Arc::new(HeldCatalog {
        firehose: Arc::clone(&firehose),
        beta: Mutex::new(Some(beta)),
    });
    let notifications = Notifications::new();
    let mut rig = Rig::with_setup_wakes(setup, firehose, Some(&notifications));
    notifications.until(&mut rig, "Home lists and the other catalogs", |desk| {
        desk.start_lists_in()
            && desk.hub().projects().generation() == 2
            && desk.hub().projects_asking()
    });
    for _ in 0..60 {
        rig.nudge();
    }
    assert_eq!(rig.desk().start_page(), Some("home"));
    (rig, release, notifications)
}

/// publishes beta's answer without pumping the window. the next frame
/// must therefore consume that exact answer, unless setup drains it first.
pub fn publish(rig: &mut Rig, release: oneshot::Sender<()>) {
    let projects = rig.desk().hub().projects();
    assert_eq!(projects.generation(), 2);
    release.send(()).expect("beta is waiting");
    tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .expect("publication waiter")
        .block_on(async {
            tokio::time::timeout(std::time::Duration::from_secs(20), projects.changed(2))
                .await
                .expect("beta published");
        });
    assert_eq!(projects.generation(), 3);
    assert!(projects.load().failed().iter().any(|(m, _)| &**m == "beta"));
}
