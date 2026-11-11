//! Sharing the server through a relay: it registers under a name only the
//! link's holders know, and each tunnel that arrives runs TLS, then the
//! network API, where the link's token admits the caller.
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use data_encoding::HEXLOWER;
use ev_relay::{Identity, Link, dial::Registration};
use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio::{sync::watch, task::JoinHandle, task::JoinSet, time::timeout};

use crate::routes::{Call, Reply, done, json_response};
use crate::{App, error::ServerError, network_router, transport, wait_shutdown};

const MAX_TUNNELS: usize = 256;
const HANDSHAKE: Duration = Duration::from_secs(10);
const FILE: &str = "share.json";

/// What `share.json` holds, which exists iff the server is sharing.
#[derive(Serialize, Deserialize)]
struct Saved {
    relay: String,
    secret: String,
    identity: String,
}

struct Running {
    relay: String,
    secret: [u8; 16],
    identity: Arc<Identity>,
    task: JoinHandle<()>,
}

#[derive(Default)]
pub(crate) struct Share {
    running: Mutex<Option<Running>>,
}

impl Share {
    /// Ends the task as a restart does, keeping the state file.
    #[cfg(test)]
    pub(crate) fn kill(&self) {
        if let Some(running) = self.running.lock().unwrap().take() {
            running.task.abort();
        }
    }

    /// Waits for the relay task to close its tunnels, after shutdown.
    pub(crate) async fn finish(&self) {
        let task = self.running.lock().unwrap().take().map(|r| r.task);
        if let Some(task) = task {
            let _ = task.await;
        }
    }
}

fn link(relay: &str, secret: [u8; 16], identity: &Identity, session: Option<String>) -> Link {
    Link {
        peer: None,
        relay: relay.to_owned(),
        secret,
        fingerprint: identity.fingerprint().to_owned(),
        session,
    }
}

fn start(app: &App, link: &Link, identity: Arc<Identity>) -> JoinHandle<()> {
    eprintln!("ev: sharing through {}", link.relay);
    let mut app = app.clone();
    app.trusted = false;
    app.admission = None;
    app.bearer = format!("Bearer {}", link.token()).into();
    tokio::spawn(relay_loop(app, link.relay.clone(), link.key(), identity))
}

/// Shares again when the previous run was sharing.
pub(crate) fn resume(app: &App) {
    let path = app.config.state_dir.join(FILE);
    let Ok(text) = std::fs::read_to_string(path) else {
        return;
    };
    let loaded = || -> Result<_, String> {
        let saved: Saved = serde_json::from_str(&text).map_err(|e| e.to_string())?;
        let secret = HEXLOWER
            .decode(saved.secret.as_bytes())
            .ok()
            .and_then(|bytes| <[u8; 16]>::try_from(bytes).ok())
            .ok_or("bad secret")?;
        let identity = Identity::from_pem(&saved.identity).map_err(|e| e.to_string())?;
        Ok((saved.relay, secret, Arc::new(identity)))
    };
    match loaded() {
        Ok((relay, secret, identity)) => {
            let link = link(&relay, secret, &identity, None);
            let task = start(app, &link, identity.clone());
            *app.share.running.lock().unwrap() = Some(Running {
                relay,
                secret,
                identity,
                task,
            });
        }
        Err(error) => eprintln!("ev: not sharing: {FILE}: {error}"),
    }
}

fn save(app: &App, relay: &str, secret: [u8; 16], identity: &Identity) -> Result<(), ServerError> {
    let saved = Saved {
        relay: relay.to_owned(),
        secret: HEXLOWER.encode(&secret),
        identity: identity.to_pem().to_owned(),
    };
    let directory = &app.config.state_dir;
    let temporary = directory.join(format!("{FILE}.tmp"));
    let _ = std::fs::remove_file(&temporary);
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&temporary)?;
    file.write_all(json!(saved).to_string().as_bytes())?;
    file.sync_all()?;
    std::fs::rename(temporary, directory.join(FILE))?;
    Ok(())
}

/// Starts sharing, or answers with the link of the share that runs.
pub(crate) fn create(call: &Call) -> Reply {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Request {
        relay: Option<String>,
        session: Option<String>,
    }
    let request: Request = call.json()?;
    if let Some(id) = &request.session {
        call.app.sessions.get(id)?;
    }
    let app = &call.app;
    let mut slot = app.share.running.lock().unwrap();
    let relay = match (&request.relay, &*slot) {
        (Some(relay), _) => relay.clone(),
        (None, Some(running)) => running.relay.clone(),
        (None, None) => {
            return Err(ServerError::invalid(
                "the server is not sharing yet: pass --relay URL",
            ));
        }
    };
    let (secret, identity) = if let Some(running) = &*slot {
        (running.secret, running.identity.clone())
    } else {
        let identity = Arc::new(Identity::generate()?);
        let fresh =
            Link::new(&relay, identity.fingerprint(), None).map_err(ServerError::invalid)?;
        (fresh.secret, identity)
    };
    let link = link(&relay, secret, &identity, request.session);
    link.check().map_err(ServerError::invalid)?;
    if slot.as_ref().is_none_or(|running| running.relay != relay) {
        save(app, &relay, secret, &identity)?;
        if let Some(old) = slot.take() {
            old.task.abort();
        }
        let task = start(app, &link, identity.clone());
        *slot = Some(Running {
            relay,
            secret,
            identity,
            task,
        });
    }
    Ok(json_response(json!({"link": link.to_string()})))
}

/// Stops sharing and closes the tunnels; every link made so far stops working.
pub(crate) fn stop(call: &Call) -> Reply {
    let mut slot = call.app.share.running.lock().unwrap();
    if let Some(running) = slot.take() {
        running.task.abort();
    }
    match std::fs::remove_file(call.app.config.state_dir.join(FILE)) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
        _ => {}
    }
    Ok(done())
}

/// Keeps a registration open for as long as the server shares, whatever the
/// relay does, and serves each tunnel that arrives.
async fn relay_loop(app: App, relay: String, key: String, identity: Arc<Identity>) {
    let stop = app.shutdown.subscribe();
    let mut tunnels = JoinSet::new();
    let mut delay = Duration::from_secs(1);
    let mut up = true;
    'shared: loop {
        let opened = tokio::select! {
            () = wait_shutdown(stop.clone()) => break,
            opened = Registration::open(&relay, &key) => opened,
        };
        if let Ok(mut registration) = opened {
            if !up {
                eprintln!("ev: relay connection is back");
                up = true;
            }
            delay = Duration::from_secs(1);
            loop {
                let next = tokio::select! {
                    () = wait_shutdown(stop.clone()) => break 'shared,
                    next = registration.next() => next,
                };
                let Ok(stream) = next else { break };
                while tunnels.try_join_next().is_some() {}
                if tunnels.len() < MAX_TUNNELS {
                    tunnels.spawn(tunnel(stream, identity.clone(), app.clone(), stop.clone()));
                }
            }
        }
        if up {
            eprintln!("ev: relay connection lost; retrying");
            up = false;
        }
        // jitter keeps many servers from returning to a relay together.
        let jitter = std::time::UNIX_EPOCH
            .elapsed()
            .map_or(0, |t| t.subsec_nanos() % 1000);
        let wait = delay + delay * jitter / 4000;
        tokio::select! {
            () = wait_shutdown(stop.clone()) => break,
            () = tokio::time::sleep(wait) => {}
        }
        delay = (delay * 2).min(Duration::from_secs(30));
    }
    // each connection has its time to finish; one that upgraded would hold
    // its tunnel for as long as its client liked.
    let _ = timeout(Duration::from_secs(5), async {
        while tunnels.join_next().await.is_some() {}
    })
    .await;
    tunnels.shutdown().await;
}

async fn tunnel(
    stream: ev_relay::Stream,
    identity: Arc<Identity>,
    app: App,
    shutdown: watch::Receiver<bool>,
) {
    // a failed handshake is a stranger or a wrong pin: nothing to log.
    let Ok(Ok(mut tls)) = timeout(HANDSHAKE, identity.accept(stream)).await else {
        return;
    };
    // the tunnel stays with this task, which a stop aborts. a connection
    // that upgrades, as a terminal's does, leaves the task that serves it;
    // holding only one end of a pipe, it ends when this task does.
    let (near, mut far) = tokio::io::duplex(64 << 10);
    let served = transport::serve_connection(
        near,
        network_router(app),
        None,
        shutdown,
        transport::HEADER_TIMEOUT,
    );
    // the tunnel and the far end go as soon as either side ends, so that
    // the connection sees a caller that left as one.
    let copied = async move {
        let _ = tokio::io::copy_bidirectional(&mut tls, &mut far).await;
    };
    tokio::join!(served, copied);
}
