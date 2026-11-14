//! One cancellable stream worker follows the selected session across switches.
use super::{Completion, Envelope, Failure, Update};
use ev_client::{Client, ConnectionStatus, Signal};
use std::{ops::ControlFlow, sync::mpsc};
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
                    );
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
                    ))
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

/// Hand `envelope` to the terminal loop, or stop once `cancel` is set.
/// A full queue blocks this thread until the loop reads from it, which
/// wakes the send, or exits, which ends it. The thread's runtime runs only
/// this worker, which has nothing else to do until the loop catches up; a
/// cancel or a new target is seen once the send returns, and the loop
/// drops the stale update by its generation.
fn send(
    sender: &mpsc::SyncSender<Envelope>,
    envelope: Envelope,
    cancel: &CancellationToken,
) -> ControlFlow<()> {
    if sender.send(envelope).is_err() || cancel.is_cancelled() {
        ControlFlow::Break(())
    } else {
        ControlFlow::Continue(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::time::Duration;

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

    fn keep_alive(generation: u64) -> Envelope {
        Envelope {
            generation,
            update: Update::Follow(Signal::KeepAlive),
        }
    }
    /// `send` of `envelope` on a thread of its own, which reports its
    /// `/proc` status file and then the outcome.
    fn sending(
        updates: mpsc::SyncSender<Envelope>,
        envelope: Envelope,
    ) -> (std::path::PathBuf, std::thread::JoinHandle<ControlFlow<()>>) {
        let (task, named) = mpsc::channel();
        let thread = std::thread::spawn(move || {
            // only linux has the link; elsewhere no test reads the status.
            task.send(std::fs::read_link("/proc/thread-self").unwrap_or_default())
                .unwrap();
            send(&updates, envelope, &CancellationToken::new())
        });
        let status = std::path::Path::new("/proc")
            .join(named.recv().unwrap())
            .join("status");
        (status, thread)
    }
    #[cfg(target_os = "linux")]
    fn voluntary_switches(status: &std::path::Path) -> u64 {
        std::fs::read_to_string(status)
            .unwrap()
            .lines()
            .find_map(|line| line.strip_prefix("voluntary_ctxt_switches:"))
            .unwrap()
            .trim()
            .parse()
            .unwrap()
    }
    #[cfg(target_os = "linux")]
    #[test]
    fn a_send_to_a_full_queue_sleeps_until_it_drains() {
        let (updates, received) = mpsc::sync_channel(1);
        updates.try_send(keep_alive(1)).unwrap();
        let (status, sender) = sending(updates, keep_alive(2));
        let before = voluntary_switches(&status);
        // a measurement window, not a wait for an event: it spans many of
        // the old 5 ms retries. one switch is the send blocking.
        std::thread::sleep(Duration::from_millis(350));
        let woke = voluntary_switches(&status) - before;
        let order: Vec<_> = [received.recv(), received.recv()]
            .map(|envelope| envelope.unwrap().generation)
            .into();
        assert_eq!(order, [1, 2]);
        assert_eq!(sender.join().unwrap(), ControlFlow::Continue(()));
        assert!(woke <= 1, "a send to a full queue woke {woke} times");
    }
    #[test]
    fn a_closed_loop_ends_a_send_to_a_full_queue() {
        let (updates, received) = mpsc::sync_channel(1);
        updates.try_send(keep_alive(1)).unwrap();
        let (_, sender) = sending(updates, keep_alive(2));
        drop(received);
        assert_eq!(sender.join().unwrap(), ControlFlow::Break(()));
    }
    #[test]
    fn a_cancelled_follow_stops_after_its_send() {
        let (updates, received) = mpsc::sync_channel(2);
        let cancel = CancellationToken::new();
        assert_eq!(
            send(&updates, keep_alive(1), &cancel),
            ControlFlow::Continue(())
        );
        cancel.cancel();
        assert_eq!(
            send(&updates, keep_alive(2), &cancel),
            ControlFlow::Break(())
        );
        drop(received);
    }
}
