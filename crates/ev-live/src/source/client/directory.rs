//! The directory half of the source: discovery, and one listing task per
//! machine.

use std::sync::Arc;
use std::time::Duration;

use ev_client::{Listed, SessionInfo};
use rustc_hash::FxHashSet;
use tokio::sync::{mpsc::Sender, watch};
use tokio::task::JoinSet;
use tokio::time::{Instant, sleep};
use tokio_util::sync::CancellationToken;

use super::Inner;
use super::registry::{LOCAL, Registry, Target, discovery_wait};
use crate::directory::{DirectoryUpdate, Interner, MachineStatus, Summary};

/// The least time between discoveries that a machine's failure asks for.
const FAILURE_GAP: Duration = Duration::from_secs(5);
/// Listings of more sessions than this convert on the blocking pool.
const OFF_WORKER: usize = 1000;
/// What the directory says of a machine discovery does not find.
const GONE: &str = "not found on the tailnet";

impl Inner {
    /// Asks the local server for the machines, unless a discovery
    /// answered within `max_age`. One runs at a time: callers that arrive
    /// meanwhile wait for it and use its answer. Answers a failure that
    /// the last one did not already report.
    pub(super) async fn discover(&self, max_age: Duration) -> Option<Arc<str>> {
        let _only = self.registry.discovering.lock().await;
        if !max_age.is_zero()
            && self
                .registry
                .discovered()
                .is_some_and(|at| at.elapsed() < max_age)
        {
            return None;
        }
        let failure = |why: String, name: Option<Arc<str>>| {
            let why: Arc<str> = why.into();
            self.registry
                .failed(&why, Instant::now(), name)
                .then_some(why)
        };
        let transport = match &self.local_transport {
            Ok(transport) => transport,
            Err(why) => return failure(why.to_string(), None),
        };
        let info = match transport.info_named().await {
            Ok(info) => info,
            Err(ev_client::InfoFailed {
                error: error @ ev_client::Error::Io(_),
                ..
            }) => {
                // nothing answered: start a server
                return failure(
                    format!("local ev server: {error}; run ev or ev serve to start one"),
                    None,
                );
            }
            // a server answered: what it said, which names its API and
            // build, on the machine it named
            Err(failed) => {
                return failure(failed.error.to_string(), failed.name.map(Arc::from));
            }
        };
        let name: Arc<str> = if info.name.is_empty() {
            LOCAL.into()
        } else {
            info.name.as_str().into()
        };
        match transport.discover_from(&self.local, info).await {
            Ok((servers, all)) => {
                self.registry.take_in(servers, all, Instant::now());
                None
            }
            // the API check's message, as the client words it.
            Err(error) => failure(error.to_string(), Some(name)),
        }
    }
}

/// A fresh full listing of every machine, for a check that must see what
/// the machines say now: no entity tag, so no `304`, and any machine
/// that fails fails the call.
pub(super) async fn relist(inner: Arc<Inner>) -> crate::source::Relisted {
    let mut all = Vec::new();
    for name in inner.registry.names() {
        let Some(target) = inner.registry.target(&name) else {
            continue;
        };
        if target.missing_since.is_some() {
            return Err(crate::request::RequestError::new(&format!(
                "{name}: {GONE}"
            )));
        }
        let mut fresh = Listed::default();
        let infos = target
            .transport
            .list_again(&mut fresh)
            .await
            .map_err(|error| crate::request::RequestError::new(&format!("{name}: {error}")))?;
        let sessions = convert(&name, &infos, &mut Interner::default()).await;
        all.push((name, sessions));
    }
    Ok(Some(all))
}

async fn send(
    out: &Sender<DirectoryUpdate>,
    cancel: &CancellationToken,
    update: DirectoryUpdate,
) -> bool {
    tokio::select! {
        () = cancel.cancelled() => false,
        sent = out.send(update) => sent.is_ok(),
    }
}

/// Runs discovery and the machines' tasks until cancelled.
pub(super) async fn run(
    inner: Arc<Inner>,
    cancel: CancellationToken,
    out: Sender<DirectoryUpdate>,
) {
    let mut tasks: JoinSet<Arc<str>> = JoinSet::new();
    let mut running: FxHashSet<Arc<str>> = FxHashSet::default();
    let mut changes = inner.registry.subscribe();
    let mut max_age = Duration::ZERO;
    // the name a failure was reported under with no machine to list
    let mut placeholder: Option<Arc<str>> = None;
    loop {
        let news = tokio::select! {
            () = cancel.cancelled() => break,
            news = inner.discover(max_age) => news,
        };
        if let Some(why) = news {
            // a machine's own task reports the failures of a machine it
            // lists; this reports those that leave nothing to list.
            let name = inner.registry.local_name();
            if inner.registry.target(&name).is_none() {
                let status = MachineStatus::Lost(why);
                let update = DirectoryUpdate::Machine {
                    machine: Arc::clone(&name),
                    status,
                };
                if !send(&out, &cancel, update).await {
                    break;
                }
                if let Some(old) = placeholder.replace(name)
                    && placeholder.as_ref() != Some(&old)
                    && !send(&out, &cancel, DirectoryUpdate::Forget(old)).await
                {
                    break;
                }
            }
        }
        spawn_missing(&inner, &mut tasks, &mut running, &cancel, &out);
        let wait = sleep(discovery_wait(&inner.config, inner.registry.found_once()));
        tokio::pin!(wait);
        loop {
            tokio::select! {
                () = cancel.cancelled() => {
                    tasks.shutdown().await;
                    return;
                }
                () = &mut wait => {
                    max_age = Duration::ZERO;
                    break;
                }
                () = inner.registry.rediscover.notified() => {
                    max_age = FAILURE_GAP;
                    break;
                }
                Some(done) = tasks.join_next(), if !tasks.is_empty() => {
                    if let Ok(name) = done {
                        running.remove(&name);
                    }
                    spawn_missing(&inner, &mut tasks, &mut running, &cancel, &out);
                }
                Ok(()) = changes.changed() => {
                    spawn_missing(&inner, &mut tasks, &mut running, &cancel, &out);
                    // the local machine is listed now: under another name,
                    // the placeholder would stay lost for ever.
                    let local = inner.registry.local_name();
                    if inner.registry.target(&local).is_some()
                        && let Some(old) = placeholder.take()
                        && old != local
                        && !send(&out, &cancel, DirectoryUpdate::Forget(old)).await
                    {
                        tasks.shutdown().await;
                        return;
                    }
                }
            }
        }
    }
    tasks.shutdown().await;
}

fn spawn_missing(
    inner: &Arc<Inner>,
    tasks: &mut JoinSet<Arc<str>>,
    running: &mut FxHashSet<Arc<str>>,
    cancel: &CancellationToken,
    out: &Sender<DirectoryUpdate>,
) {
    for name in inner.registry.names() {
        if running.insert(Arc::clone(&name)) {
            tasks.spawn(machine(
                Arc::clone(inner),
                name,
                cancel.clone(),
                out.clone(),
            ));
        }
    }
}

/// Whether a machine answered its last listing.
#[derive(PartialEq)]
enum Reach {
    Unknown,
    Up,
    Down(Arc<str>),
}

/// Waits for this target's route, presence or local discovery error to
/// change, not for an unrelated registry update. Check before waiting
/// to cover a change just before this future's first poll.
async fn target_changed(
    registry: &Registry,
    name: &str,
    target: &Target,
    changes: &mut watch::Receiver<u64>,
) {
    while registry.for_target(name, target, || {}) {
        if changes.changed().await.is_err() {
            std::future::pending::<()>().await;
        }
    }
}

/// Lists one machine until cancelled, or until it has stayed missing for
/// good; answers its name.
#[allow(
    clippy::too_many_lines,
    reason = "keep route changes, listings, and cancellation in one lifecycle"
)]
async fn machine(
    inner: Arc<Inner>,
    name: Arc<str>,
    cancel: CancellationToken,
    out: Sender<DirectoryUpdate>,
) -> Arc<str> {
    let mut wake = inner.listing_wake();
    let mut changes = inner.registry.subscribe();
    let mut listed = Listed::default();
    let mut previous: Option<Arc<Vec<SessionInfo>>> = None;
    let mut route = None;
    let mut strings = Interner::default();
    let mut reach = Reach::Unknown;
    loop {
        let Some(target) = inner.registry.target(&name) else {
            return name;
        };
        if target.renamed {
            drop_for_good(&name, &cancel, &out).await;
            return name;
        }
        if let Some(since) = target.missing_since {
            if since.elapsed() >= inner.config.forget_after {
                if drop_for_good(&name, &cancel, &out).await {
                    inner.registry.forget(&name);
                }
                return name;
            }
            if reach != Reach::Down(GONE.into()) {
                let permit = tokio::select! {
                    biased;
                    () = cancel.cancelled() => return name,
                    () = target_changed(&inner.registry, &name, &target, &mut changes) => continue,
                    permit = out.reserve() => permit,
                };
                let Ok(permit) = permit else { return name };
                let lost = DirectoryUpdate::Machine {
                    machine: Arc::clone(&name),
                    status: MachineStatus::Lost(GONE.into()),
                };
                if !inner.registry.for_target(&name, &target, || {
                    permit.send(lost);
                }) {
                    continue;
                }
                reach = Reach::Down(GONE.into());
            }
        } else {
            if route != Some(target.route) {
                // another registration or endpoint: its tag and sessions are not ours.
                listed = Listed::default();
                previous = None;
                route = Some(target.route);
            }
            // list_again commits its conditional state after a successful
            // decode. If that happened before losing the route, do not reuse
            // an unpublished response's tag (even if a missing peer returns).
            let mut read = false;
            let poll = async {
                let result = if let Some(why) = &target.error {
                    Err(why.to_string())
                } else {
                    target
                        .transport
                        .list_again(&mut listed)
                        .await
                        .map_err(|error| error.to_string())
                };
                read = result.is_ok();
                let (next, update, infos) = match result {
                    Ok(infos) => {
                        let update = if previous
                            .as_ref()
                            .is_some_and(|old| Arc::ptr_eq(old, &infos))
                        {
                            (reach != Reach::Up).then(|| DirectoryUpdate::Machine {
                                machine: Arc::clone(&name),
                                status: MachineStatus::Connected,
                            })
                        } else {
                            let sessions = convert(&name, &infos, &mut strings).await;
                            Some(DirectoryUpdate::Listing {
                                machine: Arc::clone(&name),
                                sessions,
                            })
                        };
                        (Reach::Up, update, Some(infos))
                    }
                    Err(why) => {
                        let why: Arc<str> = why.into();
                        let next = Reach::Down(Arc::clone(&why));
                        let update = (reach != next).then(|| DirectoryUpdate::Machine {
                            machine: Arc::clone(&name),
                            status: MachineStatus::Lost(why),
                        });
                        (next, update, None)
                    }
                };
                let publication = if let Some(update) = update {
                    Some((out.reserve().await.map_err(|_| ())?, update))
                } else {
                    None
                };
                let current = inner.registry.for_target(&name, &target, || {
                    if let Some((permit, update)) = publication {
                        permit.send(update);
                    }
                });
                if current {
                    if let Some(infos) = infos {
                        previous = Some(infos);
                    } else {
                        inner.registry.rediscover.notify_one();
                    }
                    reach = next;
                }
                Ok(current)
            };
            let current = tokio::select! {
                biased;
                () = cancel.cancelled() => return name,
                () = target_changed(&inner.registry, &name, &target, &mut changes) => false,
                current = poll => match current {
                    Ok(current) => current,
                    Err(()) => return name,
                },
            };
            if !current {
                if read {
                    listed = Listed::default();
                }
                continue;
            }
        }
        tokio::select! {
            biased;
            () = cancel.cancelled() => return name,
            () = target_changed(&inner.registry, &name, &target, &mut changes) => {}
            _ = wake.changed() => {}
            () = sleep(inner.config.list_interval) => {}
        }
    }
}

/// Drops a machine's sessions from the directory: an empty listing, then
/// the machine itself, which the listing would otherwise leave as
/// reachable. Whether both went.
async fn drop_for_good(
    name: &Arc<str>,
    cancel: &CancellationToken,
    out: &Sender<DirectoryUpdate>,
) -> bool {
    let empty = DirectoryUpdate::Listing {
        machine: Arc::clone(name),
        sessions: Vec::new(),
    };
    let gone = DirectoryUpdate::Forget(Arc::clone(name));
    send(out, cancel, empty).await && send(out, cancel, gone).await
}

/// The summaries of a listing; the interner is swept once for it.
pub(crate) fn summarize(
    machine: &Arc<str>,
    infos: &[SessionInfo],
    strings: &mut Interner,
) -> Vec<Summary> {
    let summaries = infos
        .iter()
        .map(|info| Summary::from_info(machine, info, strings))
        .collect();
    strings.sweep();
    summaries
}

/// Converts a listing where it lies when it is small, and on the
/// blocking pool when it is large: 50,000 sessions are tens of
/// milliseconds a worker could not give.
async fn convert(
    machine: &Arc<str>,
    infos: &Arc<Vec<SessionInfo>>,
    strings: &mut Interner,
) -> Vec<Summary> {
    if infos.len() < OFF_WORKER {
        return summarize(machine, infos, strings);
    }
    let (machine, infos) = (Arc::clone(machine), Arc::clone(infos));
    let mut owned = std::mem::take(strings);
    match tokio::task::spawn_blocking(move || {
        let summaries = summarize(&machine, &infos, &mut owned);
        (summaries, owned)
    })
    .await
    {
        Ok((summaries, owned)) => {
            *strings = owned;
            summaries
        }
        // a panic in the conversion loses this listing, not the task.
        Err(_) => Vec::new(),
    }
}

#[cfg(test)]
mod tests;
