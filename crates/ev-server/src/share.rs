//! Sharing the server through a relay: it binds a peer endpoint under a key
//! of its own, and each stream that arrives runs the network API, where the
//! link's token admits the caller.
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::sync::Mutex;
use std::time::Duration;

use data_encoding::HEXLOWER;
use ev_relay::{Link, Peer, key_id, new_key};
use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio::{
    sync::oneshot,
    task::{JoinHandle, JoinSet},
    time::timeout,
};

use crate::routes::{Call, Reply, done, json_response};
use crate::{App, error::ServerError, network_router, transport, wait_shutdown};

const MAX_STREAMS: usize = 1024;
const FILE: &str = "share.json";

/// What `share.json` holds, which exists iff the server is sharing.
#[derive(Serialize, Deserialize)]
struct Saved {
    /// `https://HOST:PORT#PIN`.
    relay: String,
    secret: String,
    /// The endpoint's secret key: it keeps the id, and so every link.
    key: String,
}

struct Running {
    relay: String,
    secret: [u8; 16],
    key: [u8; 32],
    /// Dropping it stops the task, which closes every connection.
    _stop: oneshot::Sender<()>,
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

    /// Waits for the share task to close its connections, after shutdown.
    pub(crate) async fn finish(&self) {
        let task = self.running.lock().unwrap().take().map(|r| r.task);
        if let Some(task) = task {
            let _ = task.await;
        }
    }
}

fn start(app: &App, link: &Link, key: [u8; 32]) -> Running {
    let mut served = app.clone();
    served.trusted = false;
    served.admission = None;
    served.bearer = format!("Bearer {}", link.token()).into();
    let (stop, stopped) = oneshot::channel();
    Running {
        relay: link.relay_url(),
        secret: link.secret,
        key,
        _stop: stop,
        task: tokio::spawn(run(served, link.clone(), key, stopped)),
    }
}

/// A link to the server under `key`, with `secret` when the share has one.
fn make_link(
    relay: &str,
    key: &[u8; 32],
    secret: Option<[u8; 16]>,
    session: Option<&str>,
) -> Result<Link, ServerError> {
    let mut link = Link::new(relay, key_id(key), session).map_err(ServerError::invalid)?;
    if let Some(secret) = secret {
        link.secret = secret;
    }
    Ok(link)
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
        let key = HEXLOWER
            .decode(saved.key.as_bytes())
            .ok()
            .and_then(|bytes| <[u8; 32]>::try_from(bytes).ok())
            .ok_or("bad key")?;
        let link = make_link(&saved.relay, &key, Some(secret), None).map_err(|e| e.to_string())?;
        Ok((link, key))
    };
    match loaded() {
        Ok((link, key)) => *app.share.running.lock().unwrap() = Some(start(app, &link, key)),
        Err(error) => eprintln!("ev: not sharing: {FILE}: {error}"),
    }
}

fn save(app: &App, relay: &str, secret: [u8; 16], key: [u8; 32]) -> Result<(), ServerError> {
    let saved = Saved {
        relay: relay.to_owned(),
        secret: HEXLOWER.encode(&secret),
        key: HEXLOWER.encode(&key),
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
    let (secret, key) = slot
        .as_ref()
        .map_or((None, new_key()), |r| (Some(r.secret), r.key));
    let link = make_link(&relay, &key, secret, request.session.as_deref())?;
    if slot
        .as_ref()
        .is_none_or(|running| running.relay != link.relay_url())
    {
        save(app, &link.relay_url(), link.secret, key)?;
        // the old share's task ends as it drops.
        *slot = Some(start(app, &link, key));
    }
    Ok(json_response(json!({"link": link.to_string()})))
}

/// Stops sharing and closes the connections; every link made so far stops
/// working.
pub(crate) fn stop(call: &Call) -> Reply {
    call.app.share.running.lock().unwrap().take();
    match std::fs::remove_file(call.app.config.state_dir.join(FILE)) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
        _ => {}
    }
    Ok(done())
}

/// Binds the peer, retrying while the relay is unreachable, then serves each
/// stream that arrives until the share stops.
async fn run(app: App, link: Link, key: [u8; 32], mut stopped: oneshot::Receiver<()>) {
    let shutdown = app.shutdown.subscribe();
    let mut delay = Duration::from_secs(1);
    let mut peer = loop {
        let bound = tokio::select! {
            _ = &mut stopped => return,
            () = wait_shutdown(shutdown.clone()) => return,
            bound = Peer::bind(&link.relay, link.pin, Some(key)) => bound,
        };
        match bound {
            Ok(peer) => break peer,
            Err(error) => eprintln!(
                "ev: cannot reach the relay at {}: {error}; retrying",
                link.relay
            ),
        }
        // jitter keeps many servers from returning to a relay together.
        let jitter = std::time::UNIX_EPOCH
            .elapsed()
            .map_or(0, |t| t.subsec_nanos() % 1000);
        let wait = delay + delay * jitter / 4000;
        tokio::select! {
            _ = &mut stopped => return,
            () = wait_shutdown(shutdown.clone()) => return,
            () = tokio::time::sleep(wait) => {}
        }
        delay = (delay * 2).min(Duration::from_secs(30));
    };
    eprintln!("ev: sharing through {}", link.relay);
    // iroh reconnects to the relay by itself; this only reports it.
    let mut up = true;
    let mut relay_change = Box::pin(peer.relay_is(false));
    let mut streams = JoinSet::new();
    loop {
        tokio::select! {
            _ = &mut stopped => break,
            () = wait_shutdown(shutdown.clone()) => break,
            () = &mut relay_change => {
                up = !up;
                eprintln!("{}", if up { "ev: relay connection is back" } else { "ev: relay connection lost; retrying" });
                // next, the change away from what it is now.
                relay_change = Box::pin(peer.relay_is(!up));
            }
            stream = peer.accept() => {
                let Ok(stream) = stream else { break };
                while streams.try_join_next().is_some() {}
                if streams.len() < MAX_STREAMS {
                    streams.spawn(transport::serve_connection(
                        stream,
                        network_router(app.clone()),
                        None,
                        shutdown.clone(),
                        transport::HEADER_TIMEOUT,
                    ));
                }
            }
        }
    }
    // a server that shuts down lets each request finish; a stopped share
    // cuts everything at once.
    if *shutdown.borrow() {
        let _ = timeout(Duration::from_secs(5), async {
            while streams.join_next().await.is_some() {}
        })
        .await;
    }
    // closing the connections ends the streams, upgraded ones included.
    let _ = timeout(Duration::from_secs(2), peer.close()).await;
    streams.shutdown().await;
}
