//! One cancellable stream worker follows the selected session across switches.
use super::{Completion, Envelope, Failure, Update};
use ev_client::{Client, ConnectionStatus, Signal};
use std::{ops::ControlFlow, sync::mpsc, time::Duration};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

#[derive(Clone)]
struct Target {
    client: Client,
    session: String,
    generation: u64,
    cancel: CancellationToken,
}
pub(super) struct Stream {
    target: watch::Sender<Option<Target>>,
    stop: CancellationToken,
}
impl Stream {
    pub fn new(updates: mpsc::SyncSender<Envelope>) -> Self {
        let (target, receive) = watch::channel(None);
        let stop = CancellationToken::new();
        let stopped = stop.clone();
        std::thread::spawn(move || {
            match tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                Ok(runtime) => runtime.block_on(run(receive, updates, stopped)),
                Err(error) => {
                    let _ = updates.send(Envelope {
                        generation: 0,
                        update: Update::Finished(Completion {
                            result: Err(error.into()),
                            failure: Failure::Report,
                        }),
                    });
                }
            }
        });
        Self { target, stop }
    }
    pub fn set(&self, client: Client, session: String, generation: u64) {
        if let Some(previous) = self.target.borrow().as_ref() {
            previous.cancel.cancel();
        }
        self.target.send_replace(Some(Target {
            client,
            session,
            generation,
            cancel: CancellationToken::new(),
        }));
    }
}
impl Drop for Stream {
    fn drop(&mut self) {
        self.stop.cancel();
    }
}

async fn run(
    mut targets: watch::Receiver<Option<Target>>,
    updates: mpsc::SyncSender<Envelope>,
    stop: CancellationToken,
) {
    loop {
        let target = targets.borrow_and_update().clone();
        let Some(target) = target else {
            tokio::select! {()=stop.cancelled()=>return,result=targets.changed()=>if result.is_err(){return}};
            continue;
        };
        let result = tokio::select! {
            ()=stop.cancelled()=>return,
            result=targets.changed()=>{target.cancel.cancel();if result.is_err(){return;}continue;},
            result=follow(&target,&updates)=>result,
        };
        match result {
            Err(error) if error.code() == Some("cursor") => {
                if send(
                    &updates,
                    Envelope {
                        generation: target.generation,
                        update: Update::Follow(Signal::Reset),
                    },
                    &stop,
                )
                .await
                .is_break()
                {
                    return;
                }
            }
            result => {
                if let Err(error) = result {
                    let _ = send(
                        &updates,
                        Envelope {
                            generation: target.generation,
                            update: Update::Finished(Completion {
                                result: Err(error.into()),
                                failure: Failure::Report,
                            }),
                        },
                        &stop,
                    )
                    .await;
                }
                tokio::select! {()=stop.cancelled()=>return,result=targets.changed()=>if result.is_err(){return}};
            }
        }
    }
}

async fn follow(
    target: &Target,
    updates: &mpsc::SyncSender<Envelope>,
) -> Result<(), ev_client::Error> {
    let events = updates.clone();
    let status = updates.clone();
    let generation = target.generation;
    let cancel = target.cancel.clone();
    target
        .client
        .follow_raw_with_status(
            &target.session,
            0,
            target.cancel.clone(),
            move |value| {
                let sender = events.clone();
                let cancel = cancel.clone();
                async move {
                    let sequence = value
                        .get("seq")
                        .and_then(serde_json::Value::as_u64)
                        .unwrap_or_default();
                    let signal = if value["type"] == "ping" {
                        Signal::KeepAlive
                    } else {
                        match serde_json::from_value(value) {
                            Ok(event) => Signal::Event(Box::new(event)),
                            Err(error) if sequence > 0 => {
                                Signal::Unreadable(sequence, error.to_string())
                            }
                            Err(error) => return Err(ev_client::Error::Decode(error.to_string())),
                        }
                    };
                    Ok(send(
                        &sender,
                        Envelope {
                            generation,
                            update: Update::Follow(signal),
                        },
                        &cancel,
                    )
                    .await)
                }
            },
            move |connection| {
                let signal = match connection {
                    ConnectionStatus::Connected => Signal::Connected,
                    ConnectionStatus::Lost(error) => Signal::Lost(error),
                };
                // transport status may coalesce; durable events use awaited admission.
                let _ = status.try_send(Envelope {
                    generation,
                    update: Update::Follow(signal),
                });
            },
        )
        .await
}

async fn send(
    sender: &mpsc::SyncSender<Envelope>,
    mut envelope: Envelope,
    cancel: &CancellationToken,
) -> ControlFlow<()> {
    loop {
        match sender.try_send(envelope) {
            Ok(()) => return ControlFlow::Continue(()),
            Err(mpsc::TrySendError::Disconnected(_)) => return ControlFlow::Break(()),
            Err(mpsc::TrySendError::Full(pending)) => envelope = pending,
        }
        tokio::select! {()=cancel.cancelled()=>return ControlFlow::Break(()),()=tokio::time::sleep(Duration::from_millis(5))=>{}}
    }
}
