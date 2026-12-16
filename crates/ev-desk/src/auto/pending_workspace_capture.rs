//! Offscreen evidence for sourced startup, refusal, and the ready handoff.
use super::offscreen::Window;
use crate::app::Setup;
use crate::mention::Mention;
use ev_host::{Button, Event, Modifiers, Pointer, PointerKind};
use ev_live::{Batch, BoxFuture, DirectoryUpdate, RequestError, SessionKey, Signal, Source};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};
use tokio::sync::mpsc::Sender;
use tokio_util::sync::CancellationToken;

#[derive(Default)]
struct Fixture {
    calls: AtomicUsize,
    release: Arc<tokio::sync::Notify>,
}

impl Source for Fixture {
    fn watch(
        &self,
        cancel: CancellationToken,
        out: Sender<DirectoryUpdate>,
    ) -> BoxFuture<'static, ()> {
        Box::pin(async move {
            let _ = out
                .send(DirectoryUpdate::Listing {
                    machine: "local".into(),
                    sessions: Vec::new(),
                })
                .await;
            cancel.cancelled().await;
        })
    }

    fn follow(
        &self,
        key: SessionKey,
        _: u64,
        cancel: CancellationToken,
        out: Sender<Batch>,
    ) -> BoxFuture<'static, ()> {
        Box::pin(async move {
            let header = serde_json::from_value(serde_json::json!({
                "seq": 1, "time": "2026-10-18T12:00:00Z", "type": "session",
                "session": {"id": key.id, "cwd": "/work/ev", "title":"Workspace review",
                    "volume": {"handle":"11111111111111111111111111111111", "request_hash":"capture", "inputs":[]}}
            }))
            .unwrap();
            let ready = serde_json::from_value(serde_json::json!({
                "seq": 2, "time": "2026-10-18T12:00:01Z", "type": "workspace_ready",
                "workspace_ready": {"id": key.id, "path":"/work/ev"}
            }))
            .unwrap();
            let _ = out
                .send(Batch::now(vec![
                    Signal::Connected,
                    Signal::Event(Box::new(header)),
                    Signal::Event(Box::new(ready)),
                ]))
                .await;
            cancel.cancelled().await;
        })
    }

    fn request(
        &self,
        _: SessionKey,
        _: ev_live::Command,
    ) -> BoxFuture<'static, Result<(), RequestError>> {
        Box::pin(async { Ok(()) })
    }

    fn create_volume_session(
        &self,
        machine: Arc<str>,
        create: ev_client::VolumeSessionCreate,
        progress: Box<dyn Fn(&str) + Send>,
    ) -> BoxFuture<'static, Result<ev_live::CreatedSession, RequestError>> {
        let attempt = self.calls.fetch_add(1, Ordering::SeqCst);
        let release = self.release.clone();
        Box::pin(async move {
            progress("Resolving Git source ev");
            progress("Copying volume fixtures");
            if attempt == 0 {
                release.notified().await;
                Err(RequestError::new(
                    "The source volume is not available on this machine.",
                ))
            } else {
                Ok(ev_live::CreatedSession {
                    key: SessionKey {
                        machine,
                        id: create.id.into(),
                    },
                    incarnation: Some("fixture-incarnation".into()),
                })
            }
        })
    }
}

fn wait(window: &mut Window, mut until: impl FnMut(&mut Window) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        window.draw();
        if until(window) {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "capture did not reach the expected state"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn click(window: &mut Window, label: &str) {
    let rect = window
        .script
        .handler()
        .geometry()
        .iter()
        .find(|node| node.label() == label)
        .unwrap()
        .rect();
    for kind in [PointerKind::Down, PointerKind::Up] {
        window.send(Event::Pointer(Pointer {
            kind,
            position: (rect.x + rect.w / 2.0, rect.y + rect.h / 2.0),
            button: Some(Button::Left),
            clicks: 1,
            modifiers: Modifiers::NONE,
            time: ev_host::Time::default(),
        }));
        window.draw();
    }
}

#[test]
#[ignore = "explicit offscreen Metal capture; EV_PENDING_WORKSPACE_CAPTURE names the output directory"]
fn native_pending_workspace_captures() {
    let output = std::env::var_os("EV_PENDING_WORKSPACE_CAPTURE").expect("capture directory");
    let output = Path::new(&output);
    std::fs::create_dir_all(output).unwrap();
    let source = Arc::new(Fixture::default());
    let mut window = Window::new(Setup::new(source.clone()), 960, 620, false);
    window.desk().stage_home(
        &[],
        vec![Mention::Repository("cirocosta/ev".into())],
        "Review the checkout and fixtures.",
    );
    wait(&mut window, |w| {
        !w.desk().sidebar().snapshot().machines.is_empty()
    });
    click(&mut window, "Start");
    wait(&mut window, |w| {
        w.desk().pending_setup_shown("Copying volume fixtures")
    });
    window.save(output, "preparing");
    source.release.notify_one();
    wait(&mut window, |w| {
        w.desk().pending_setup_shown("Workspace failed")
    });
    window.save(output, "failed");
    click(&mut window, "Retry");
    wait(&mut window, |w| {
        w.desk()
            .feed()
            .is_some_and(|feed| feed.snapshot().rows.iter().any(|row| matches!(&*row.body, ev_live::RowBody::Setup(setup) if setup.state == ev_live::row::model::SetupState::Ready)))
    });
    window.save(output, "ready");
}
