//! The failed binding snapshot may be obsolete before a panel replaces its watch.

use super::*;
use ev_live::{BoxFuture, MemoryAnswer, MemoryConnection, MemoryRequest, Source};
use std::sync::mpsc;
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

type Bind = oneshot::Sender<Result<Arc<MemoryConnection>, RequestError>>;
type Write = oneshot::Sender<Result<MemoryAnswer, RequestError>>;

struct BindingGate(mpsc::Sender<Bind>);
struct WriteGate(mpsc::Sender<Write>);

macro_rules! inert {
    () => {
        fn follow(
            &self,
            _: ev_live::SessionKey,
            _: u64,
            cancel: CancellationToken,
            _: tokio::sync::mpsc::Sender<ev_live::Batch>,
        ) -> BoxFuture<'static, ()> {
            Box::pin(async move { cancel.cancelled().await })
        }
        fn watch(
            &self,
            cancel: CancellationToken,
            _: tokio::sync::mpsc::Sender<ev_live::DirectoryUpdate>,
        ) -> BoxFuture<'static, ()> {
            Box::pin(async move { cancel.cancelled().await })
        }
    };
}

impl Source for BindingGate {
    inert!();
    fn bind_memory(
        self: Arc<Self>,
        _: Arc<str>,
    ) -> BoxFuture<'static, Result<Arc<MemoryConnection>, RequestError>> {
        let (answer, wait) = oneshot::channel();
        let _ = self.0.send(answer);
        Box::pin(async move { wait.await.expect("the test answers binding") })
    }
}

impl Source for WriteGate {
    inert!();
    fn memory(
        &self,
        _: Arc<str>,
        request: MemoryRequest,
    ) -> BoxFuture<'static, Result<MemoryAnswer, RequestError>> {
        match request {
            MemoryRequest::Scope { .. } => {
                Box::pin(async { Ok(MemoryAnswer::List(Arc::new(ev_live::MemoryList::default()))) })
            }
            MemoryRequest::Proposals => {
                Box::pin(async { Ok(MemoryAnswer::Proposals(Arc::from([]))) })
            }
            _ => {
                let (answer, wait) = oneshot::channel();
                let _ = self.0.send(answer);
                Box::pin(async move { wait.await.expect("the test answers the write") })
            }
        }
    }
}

fn receive<T>(gate: &mpsc::Receiver<T>) -> T {
    gate.recv_timeout(Duration::from_secs(10))
        .expect("the exact operation entered")
}

#[test]
fn a_failed_observation_cannot_call_a_dispatched_retry_not_sent() {
    let (bind, binds) = mpsc::channel();
    let source = Arc::new(BindingGate(bind));
    let hub = Hub::new(
        source,
        ev_live::Wakes::new(|| {}),
        ev_live::Config::default(),
    );
    let scope = MemoryScope::Machine("alpha".into());
    let mut panel = Panel::default();
    panel.show_scope(&hub, &scope);
    receive(&binds)
        .send(Err(RequestError::new("initial binding failed")))
        .expect("initial binding waits");
    let slot = panel.watch().expect("watch").slot().clone();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .expect("runtime");
    runtime.block_on(async {
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let (snap, generation) = slot.load_with_generation();
                if snap.error.is_some() {
                    break;
                }
                slot.changed(generation).await;
            }
        })
        .await
        .expect("binding failure published");
    });
    // this is the read machine_ops made before the runtime retried
    let observed = panel
        .watch()
        .expect("watch")
        .connection()
        .expect("failed binding");
    assert!(observed.is_err());
    let retry = receive(&binds);
    panel.start_remember();
    let edit = panel.edit.as_mut().expect("editor");
    edit.state.set_text("retained retry draft");
    let send = Send {
        kind: Kind::Remember,
        act: MemoryAct::Remember {
            text: "retained retry draft".into(),
        },
        id: "".into(),
        text: "retained retry draft".into(),
        generation: edit.generation,
    };
    let _ticket = panel.track(&send);
    panel.watch().expect("watch").act(send.act, |_| {});
    let (write, writes) = mpsc::channel();
    let connection = Arc::new(MemoryConnection::from_source(
        Arc::new(WriteGate(write)),
        "alpha".into(),
    ));
    retry
        .send(Ok(Arc::clone(&connection)))
        .expect("retry waits");
    let answer = receive(&writes); // actual old request dispatched before replacement
    let (new_write, _new_writes) = mpsc::channel();
    let next = Arc::new(MemoryConnection::from_source(
        Arc::new(WriteGate(new_write)),
        "alpha".into(),
    ));
    assert!(!connection.same_route(&next));
    panel.rebind(&hub, &scope, next);
    answer
        .send(Err(RequestError::new("old write refused")))
        .expect("dispatched write survives");
    assert!(panel.notices.changed, "the dispatched retry may have acted");
    let edit = panel.edit.as_ref().expect("draft remains");
    assert_eq!(edit.state.text(), "retained retry draft");
    assert!(edit.note.as_ref().expect("outcome notice").uncertain);
}

#[test]
fn an_older_send_cannot_settle_a_new_send_from_the_same_editor_generation() {
    for answer in [
        Ok(None),
        Err(RequestError::new("old refusal")),
        Err(RequestError::Uncertain("old response lost".into())),
    ] {
        let mut panel = Panel::default();
        panel.start_remember();
        let edit = panel.edit.as_mut().expect("editor");
        edit.state.set_text("same draft");
        let send = Send {
            kind: Kind::Remember,
            act: MemoryAct::Remember {
                text: "same draft".into(),
            },
            id: "".into(),
            text: "same draft".into(),
            generation: edit.generation,
        };
        let old = panel.track(&send);
        // a handoff keeps this editor and permits a new submission
        panel.edit.as_mut().expect("retained editor").saving = false;
        let current = panel.track(&send);
        panel.answered(&old, answer, "this session");
        let edit = panel
            .edit
            .as_ref()
            .expect("only the exact current send can close the editor");
        assert!(
            edit.saving,
            "an old outcome cannot clear the current Saving state"
        );
        assert!(
            edit.note.is_none(),
            "an old outcome cannot replace the current note"
        );
        assert!(panel.sent.contains_key(&current.number));
    }
}

#[test]
fn failed_reopen_retires_every_old_kind_once_and_recovery_cannot_replay_it() {
    let (write, _writes) = mpsc::channel();
    let connection = Arc::new(MemoryConnection::from_source(
        Arc::new(WriteGate(write)),
        "alpha".into(),
    ));
    for kind in [
        Kind::Remember,
        Kind::Edit,
        Kind::Forget,
        Kind::Undo,
        Kind::Restore,
        Kind::Move,
        Kind::Accept,
        Kind::Reject,
        Kind::UndoMerge,
    ] {
        let mut panel = Panel::default();
        panel.start_remember();
        let edit = panel.edit.as_mut().expect("editor");
        edit.state.set_text("retained input");
        let send = Send {
            kind,
            act: MemoryAct::Remember {
                text: "retained input".into(),
            },
            id: "f".into(),
            text: "retained input".into(),
            generation: edit.generation,
        };
        let ticket = panel.track(&send);
        panel
            .sent
            .get_mut(&ticket.number)
            .expect("pending send")
            .origin = Origin::Stopped(Some(Arc::clone(&connection)));
        panel.answered(&ticket, Ok(None), "this session");
        assert_eq!(panel.buffered, 1);
        panel.compare(&Err(()));
        assert!(panel.notices.unverified, "{kind:?}");
        assert_eq!(panel.buffered, 0);
        assert!(
            !panel.sent.contains_key(&ticket.number),
            "the held callback's ticket was consumed"
        );
        panel.compare(&Ok(Arc::clone(&connection)));
        assert_eq!(panel.take_answers(), [] as [String; 0]);
        assert!(
            panel.notices.unverified,
            "recovery keeps the uncertainty warning"
        );
        assert_eq!(
            panel.edit.as_ref().expect("input remains").state.text(),
            "retained input"
        );
        assert!(panel.answered(&ticket, Ok(None), "this session").is_none());
    }
}
