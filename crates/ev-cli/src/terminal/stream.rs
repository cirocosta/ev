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
        .follow_events_with_status(
            &target.session,
            0,
            target.cancel.clone(),
            move |signal| {
                let sender = events.clone();
                let cancel = cancel.clone();
                async move {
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};

    #[tokio::test]
    async fn unreadable_durable_event_is_reported_and_followed_past() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut head = Vec::new();
            while !head.ends_with(b"\r\n\r\n") {
                let mut byte = [0];
                stream.read_exact(&mut byte).unwrap();
                head.push(byte[0]);
            }
            let body = concat!(
                "{\"type\":\"ping\"}\n",
                "{\"seq\":1,\"type\":\"message\",\"time\":\"not a time\"}\n",
                "{\"seq\":2,\"type\":\"close\",\"time\":\"2026-01-01T00:00:00Z\"}\n",
            );
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
            .unwrap();
        });
        let (updates, received) = mpsc::sync_channel(16);
        let target = Target {
            client: Client::new(ev_client::Endpoint::Tcp(address.to_string()), "fixture"),
            session: "s".into(),
            generation: 7,
            cancel: CancellationToken::new(),
        };
        follow(&target, &updates).await.unwrap();
        server.join().unwrap();
        let signals: Vec<_> = received
            .try_iter()
            .map(|envelope| {
                assert_eq!(envelope.generation, 7);
                match envelope.update {
                    Update::Follow(signal) => signal,
                    _ => panic!("not a follow update"),
                }
            })
            .collect();
        assert!(
            matches!(
                signals.as_slice(),
                [
                    Signal::Connected,
                    Signal::KeepAlive,
                    Signal::Unreadable(1, _),
                    Signal::Event(close),
                ] if close.seq == 2 && close.kind == "close"
            ),
            "{signals:?}"
        );
    }
}
