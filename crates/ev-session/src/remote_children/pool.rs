//! Remote children over the same client transport as the viewer.
use super::{
    CALL_TIMEOUT, ObservationFence, PreparedLaunch, RemoteChildren, RemoteHandle, check,
    observation::{Observation, ObservationCell, ObservationEvidence, RetiredObservation},
    parent_client, remaining, remote_error, under_fence, unfenced,
};
use crate::delegation::task_id;
use crate::{
    ErrorCode, Result, SessionError,
    delegation::{stop_request, task::Task},
    lock, valid_id,
};
use ev_client::Client;
use ev_protocol::{
    Input,
    peer::{Mail, MailReceipt, PeerList, PeerPage},
};
use serde_json::Value;
use std::{
    collections::HashMap,
    sync::{Arc, Mutex, atomic::AtomicBool},
    time::Duration,
};

// passive pages fold an unloaded journal on the remote server.
const PEER_TIMEOUT: Duration = Duration::from_secs(10);

type Resolver = Arc<dyn Fn(&str) -> Result<Client> + Send + Sync>;

type Listing = Arc<dyn Fn(&AtomicBool) -> Result<Value> + Send + Sync>;

type ObservationKey = (String, String);

struct ObservationRequest<'a> {
    client: &'a Client,
    handle: &'a RemoteHandle,
    cancel: &'a AtomicBool,
    deadline: Option<std::time::Instant>,
}

fn observation_key(handle: &RemoteHandle) -> ObservationKey {
    (handle.machine.clone(), handle.session.clone())
}

pub struct RemotePool {
    resolve: Resolver,
    list: Listing,
    // Release the index before taking a cell lock; replay can fold a large batch.
    observations: Mutex<HashMap<ObservationKey, ObservationCell>>,
}

impl RemotePool {
    pub fn new(resolve: Resolver, list: Listing) -> Self {
        Self {
            resolve,
            list,
            observations: Mutex::default(),
        }
    }
    fn observation(&self, handle: &RemoteHandle) -> ObservationCell {
        lock(&self.observations)
            .entry(observation_key(handle))
            .or_default()
            .clone()
    }
    fn cached_observation(&self, handle: &RemoteHandle) -> Option<ObservationCell> {
        lock(&self.observations)
            .get(&observation_key(handle))
            .cloned()
    }
    fn with_observation<T>(
        &self,
        handle: &RemoteHandle,
        f: impl FnOnce(&mut Observation) -> T,
    ) -> T {
        let cell = self.observation(handle);
        let mut observation = lock(&cell);
        let revision = observation
            .revision
            .checked_add(1)
            .expect("observation revision exhausted");
        let result = f(&mut observation);
        observation.revision = revision;
        result
    }
    fn has_input(&self, client: &Client, handle: &RemoteHandle, input: &Input) -> bool {
        self.cached_observation(handle).is_some_and(|cell| {
            let observation = lock(&cell);
            observation.endpoint.as_ref() == Some(client.endpoint())
                && observation.state.seen(&input.id)
        })
    }
    fn client(&self, handle: &RemoteHandle, cancel: &AtomicBool) -> Result<Client> {
        check(cancel)?;
        if handle.machine.is_empty() || !valid_id(&handle.session) || handle.client.is_empty() {
            return Err(SessionError::invalid("invalid remote child handle"));
        }
        let client = (self.resolve)(&handle.machine)?;
        check(cancel)?;
        Ok(Client::new(
            client.endpoint().clone(),
            handle.client.clone(),
        ))
    }
    fn ensure_created(
        &self,
        client: &Client,
        handle: &RemoteHandle,
        description: &Value,
        cancel: &AtomicBool,
    ) -> Result<()> {
        check(cancel)?;
        let info = match client
            .create_child(description, CALL_TIMEOUT)
            .map_err(|error| remote_error(&error))
        {
            Ok(info) => info,
            Err(error) if error.code == ErrorCode::Unavailable => {
                check(cancel)?;
                let info = self
                    .observe_on(client, handle, cancel)
                    .map_err(|_| error.clone())?;
                if info["id"] != description["id"] || info["parent"] != description["parent"] {
                    return Err(SessionError::conflict(
                        "remote session belongs to another parent",
                    ));
                }
                info
            }
            Err(error) => return Err(error),
        };
        if info["id"] != description["id"] || info["parent"] != description["parent"] {
            return Err(SessionError::conflict(
                "remote session identity belongs to another parent or tool call",
            ));
        }
        if let Some(controller) = info["controller"].as_str() {
            self.with_observation(handle, |observation| {
                observation.bind_endpoint(client.endpoint());
                observation.controller = controller.into();
            });
        }
        Ok(())
    }
    fn ensure_submitted(
        &self,
        client: &Client,
        handle: &RemoteHandle,
        input: &Input,
        cancel: &AtomicBool,
    ) -> Result<()> {
        check(cancel)?;
        if self.has_input(client, handle, input) {
            return Ok(());
        }
        match client
            .submit_with_timeout(&handle.session, input, CALL_TIMEOUT)
            .map_err(|error| remote_error(&error))
        {
            Ok(()) => Ok(()),
            Err(error) if error.code == ErrorCode::Unavailable => {
                self.observe_on(client, handle, cancel)
                    .map_err(|_| error.clone())?;
                if self.has_input(client, handle, input) {
                    Ok(())
                } else {
                    Err(error)
                }
            }
            Err(error) => Err(error),
        }
    }
    /// A client for a machine that serves passive peer routes.
    fn peer_client(&self, machine: &str, cancel: &AtomicBool) -> Result<Client> {
        check(cancel)?;
        if machine.is_empty() {
            return Err(SessionError::invalid("a remote peer needs a machine"));
        }
        (self.resolve)(machine)
    }
    fn observe_on(
        &self,
        client: &Client,
        handle: &RemoteHandle,
        cancel: &AtomicBool,
    ) -> Result<Value> {
        let cell = self.observation(handle);
        let base = lock(&cell).clone();
        Self::fold_observation(
            &ObservationRequest {
                client,
                handle,
                cancel,
                deadline: None,
            },
            &cell,
            &base,
            &unfenced,
            &mut None,
        )
    }

    fn observe_before(
        &self,
        handle: &RemoteHandle,
        cancel: &AtomicBool,
        deadline: Option<std::time::Instant>,
    ) -> Result<(Client, Value)> {
        self.observe_fenced(handle, cancel, deadline, &unfenced)
            .map(|(client, snapshot, _, _)| (client, snapshot))
    }

    fn observe_fenced(
        &self,
        handle: &RemoteHandle,
        cancel: &AtomicBool,
        deadline: Option<std::time::Instant>,
        fence: &ObservationFence<'_>,
    ) -> Result<(Client, Value, ObservationCell, u64)> {
        let cell = self.observation(handle);
        let base = under_fence(fence, || Ok(lock(&cell).clone()))?;
        let resolved = self.client(handle, cancel);
        let client = under_fence(fence, || {
            Self::check_observation(&lock(&cell), &base)?;
            resolved
        })?;
        let mut revision = None;
        let snapshot = Self::fold_observation(
            &ObservationRequest {
                client: &client,
                handle,
                cancel,
                deadline,
            },
            &cell,
            &base,
            fence,
            &mut revision,
        )?;
        Ok((
            client,
            snapshot,
            cell,
            revision.expect("successful fold records a revision"),
        ))
    }

    fn check_observation(current: &Observation, base: &Observation) -> Result<()> {
        if current.revision != base.revision
            || current.endpoint != base.endpoint
            || current.state.last_seq != base.state.last_seq
        {
            return Err(SessionError::unavailable(
                "remote child observation was superseded",
            ));
        }
        Ok(())
    }

    fn fold_observation(
        request: &ObservationRequest<'_>,
        cell: &ObservationCell,
        base: &Observation,
        fence: &ObservationFence<'_>,
        revision: &mut Option<u64>,
    ) -> Result<Value> {
        let ObservationRequest {
            client,
            handle,
            cancel,
            deadline,
        } = *request;
        check(cancel)?;
        let after = if base.endpoint.as_ref() == Some(client.endpoint()) {
            base.state.last_seq
        } else {
            0
        };
        let candidate = (|| {
            let (events, complete) = client
                .child_event_batch(&handle.session, after, remaining(deadline)?)
                .map_err(|error| {
                    if error.code() == Some("cursor") {
                        SessionError::conflict("remote child history was replaced or truncated; inspect it before continuing")
                    } else {
                        remote_error(&error)
                    }
                })?;
            #[cfg(test)]
            tests::BEFORE_FOLD.with(|hook| {
                if let Some(hook) = hook.take() {
                    hook();
                }
            });
            let mut candidate = base.clone();
            candidate.bind_endpoint(client.endpoint());
            candidate.apply(handle, &events)?;
            let snapshot = complete.then(|| candidate.snapshot());
            Ok::<_, SessionError>((candidate, snapshot))
        })();
        let mut retired = None;
        let result = under_fence(fence, || {
            let mut current = lock(cell);
            check(cancel)?;
            Self::check_observation(&current, base)?;
            *revision = Some(base.revision);
            let (mut candidate, snapshot) = candidate?;
            candidate.revision = base
                .revision
                .checked_add(1)
                .expect("observation revision exhausted");
            *revision = Some(candidate.revision);
            retired = Some(std::mem::replace(&mut *current, candidate));
            snapshot.ok_or_else(|| SessionError::unavailable("remote child replay is catching up"))
        });
        // partial replay also replaces the cell; retire it after both guards unwind.
        drop(retired);
        result
    }
    fn expect_task(
        &self,
        handle: &RemoteHandle,
        parent: &Value,
        input: &Input,
    ) -> Result<Option<Observation>> {
        self.with_observation(handle, |observation| observation.expect_task(parent, input))
    }
}

impl RemoteChildren for RemotePool {
    fn coordinate(
        &self,
        machine: &str,
        session: &str,
        request: &ev_protocol::coordination::CoordinationRequest,
        timeout: Duration,
        cancel: &AtomicBool,
    ) -> Result<ev_protocol::coordination::CoordinationResponse> {
        if timeout.is_zero() {
            return Err(SessionError::unavailable(
                "tree coordination deadline exceeded",
            ));
        }
        let client = self.peer_client(machine, cancel)?;
        check(cancel)?;
        let response = client
            .coordinate(session, request, timeout.min(CALL_TIMEOUT))
            .map_err(|error| peer_error(&error))?;
        check(cancel)?;
        Ok(response)
    }
    fn peer_list(
        &self,
        machine: &str,
        after: u64,
        limit: usize,
        cancel: &AtomicBool,
    ) -> Result<PeerList> {
        let client = self.peer_client(machine, cancel)?;
        let list = client
            .peers(after, limit, PEER_TIMEOUT)
            .map_err(|error| peer_error(&error))?;
        check(cancel)?;
        Ok(list)
    }
    fn peer_page(
        &self,
        machine: &str,
        session: &str,
        after: u64,
        limit: usize,
        cancel: &AtomicBool,
    ) -> Result<PeerPage> {
        let client = self.peer_client(machine, cancel)?;
        let page = client
            .peer(session, after, limit, PEER_TIMEOUT)
            .map_err(|error| peer_error(&error))?;
        check(cancel)?;
        if page.session.session != session {
            return Err(SessionError::invalid(
                "remote server answered for another session",
            ));
        }
        Ok(page)
    }
    fn send_mail(&self, machine: &str, mail: &Mail, cancel: &AtomicBool) -> Result<MailReceipt> {
        let client = self.peer_client(machine, cancel)?;
        let receipt = client
            .send_mail(mail, PEER_TIMEOUT)
            .map_err(|error| peer_error(&error))?;
        if receipt.id != mail.id {
            return Err(SessionError::unavailable(
                "remote server returned another receipt; retry with the same key",
            ));
        }
        Ok(receipt)
    }
    fn models(&self, machine: &str, cancel: &AtomicBool) -> Result<Value> {
        check(cancel)?;
        let client = (self.resolve)(machine)?;
        let result = client
            .child_models(CALL_TIMEOUT)
            .map_err(|error| remote_error(&error))?;
        check(cancel)?;
        Ok(result)
    }
    fn machines(&self, cancel: &AtomicBool) -> Result<Value> {
        check(cancel)?;
        (self.list)(cancel)
    }
    fn launch(
        &self,
        machine: &str,
        description: Value,
        input: Input,
        cancel: &AtomicBool,
    ) -> Result<RemoteHandle> {
        self.prepare_launch(machine, description, input, cancel)?(cancel, &|| Ok(true))?
            .ok_or_else(|| SessionError::unavailable("remote launch was cancelled"))
    }
    fn prepare_launch(
        &self,
        machine: &str,
        description: Value,
        input: Input,
        cancel: &AtomicBool,
    ) -> Result<PreparedLaunch<'_>> {
        check(cancel)?;
        let session = description["id"].as_str().unwrap_or_default().to_owned();
        let parent = description["parent"]["session"]
            .as_str()
            .unwrap_or_default();
        let call = description["parent"]["call"].as_str().unwrap_or_default();
        if machine.is_empty()
            || !valid_id(&session)
            || !valid_id(parent)
            || call.is_empty()
            || description["parent"]["machine"]
                .as_str()
                .is_none_or(str::is_empty)
            || !valid_id(&input.id)
        {
            return Err(SessionError::invalid(
                "remote child requires machine, session, parent, call and deterministic input identities",
            ));
        }
        let handle = RemoteHandle {
            machine: machine.into(),
            client: parent_client(&session),
            session,
        };
        let client = self.client(&handle, cancel)?;
        Ok(Box::new(move |cancel, claim| {
            check(cancel)?;
            drop(self.expect_task(&handle, &description["parent"], &input)?);
            if !claim()? {
                return Ok(None);
            }
            self.ensure_created(&client, &handle, &description, cancel)?;
            if !claim()? {
                return Ok(None);
            }
            self.ensure_submitted(&client, &handle, &input, cancel)?;
            check(cancel)?;
            Ok(Some(handle))
        }))
    }
    fn observe(&self, handle: &RemoteHandle, cancel: &AtomicBool) -> Result<Value> {
        self.observe_before(handle, cancel, None)
            .map(|(_, snapshot)| snapshot)
    }
    fn observe_stopped(
        &self,
        handle: &RemoteHandle,
        parent: &Value,
        input: &Input,
        _finish_stop: bool,
        cancel: &AtomicBool,
    ) -> Result<Value> {
        drop(self.expect_task(handle, parent, input)?);
        self.observe(handle, cancel)
    }
    fn observe_bound(
        &self,
        handle: &RemoteHandle,
        parent: &Value,
        input: &Input,
        _stopped: bool,
        cancel: &AtomicBool,
        fence: &ObservationFence<'_>,
    ) -> Option<ObservationEvidence> {
        let cell = self.observation(handle);
        let mut retired = None;
        let bound = under_fence(fence, || {
            let mut state = lock(&cell);
            let revision = state.revision;
            let binding = state.expect_task(parent, input).map(|displaced| {
                retired = displaced;
                if retired.is_some() {
                    state.revision = revision
                        .checked_add(1)
                        .expect("observation revision exhausted");
                }
            });
            Ok((state.clone(), binding))
        });
        // a first binding can retire a populated replay, just like publication.
        drop(retired);
        let (base, binding) = bound.ok()?;
        let mut revision = Some(base.revision);
        let mut sender = None;
        let result = binding.and_then(|()| {
            let resolved = self.client(handle, cancel);
            under_fence(fence, || {
                Self::check_observation(&lock(&cell), &base)?;
                revision = Some(base.revision);
                Ok(())
            })?;
            let client = resolved?;
            revision = None;
            let result = Self::fold_observation(
                &ObservationRequest {
                    client: &client,
                    handle,
                    cancel,
                    deadline: None,
                },
                &cell,
                &base,
                fence,
                &mut revision,
            );
            sender = Some(client);
            result
        });
        Some(ObservationEvidence {
            result,
            revision: Some((cell, revision?)),
            client: sender,
        })
    }
    fn report(&self, handle: &RemoteHandle, cancel: &AtomicBool) -> Result<Option<String>> {
        let client = self.client(handle, cancel)?;
        let mut task = Task::new(task_id(&handle.session));
        // replayed from the start rather than kept: an observation caps
        // the answer so that a followed child costs a bounded amount.
        let mut after = 0;
        loop {
            let (events, complete) = client
                .child_event_batch(&handle.session, after, CALL_TIMEOUT)
                .map_err(|error| remote_error(&error))?;
            check(cancel)?;
            let before = after;
            for event in &events {
                // the live frame that ends a replay has no sequence.
                let seq = event["seq"].as_u64().unwrap_or_default();
                if seq > after {
                    after = seq;
                    task.event(event);
                }
            }
            if task.outcome.is_some() || complete {
                return Ok(task.outcome.map(|outcome| outcome.text));
            }
            if after == before {
                return Err(SessionError::unavailable(
                    "remote child replay is catching up",
                ));
            }
        }
    }
    fn bind_stop_task(
        &self,
        handle: &RemoteHandle,
        parent: &Value,
        input: &Input,
    ) -> Result<Option<RetiredObservation>> {
        Ok(self
            .expect_task(handle, parent, input)?
            .map(|observation| RetiredObservation {
                _observation: observation,
            }))
    }
    fn request_stop(&self, handle: &RemoteHandle, cancel: &AtomicBool) -> Result<bool> {
        self.request_stop_fenced(handle, cancel, &unfenced)
    }
    fn request_stop_fenced(
        &self,
        handle: &RemoteHandle,
        cancel: &AtomicBool,
        fence: &ObservationFence<'_>,
    ) -> Result<bool> {
        let (client, observed, cell, revision) =
            self.observe_fenced(handle, cancel, None, fence)?;
        under_fence(fence, || check_revision(&cell, revision, cancel))?;
        let Some(turn) = observed["turn"].as_str() else {
            return Ok(false);
        };
        // a server older than the bound input refuses it, and the caller
        // interrupts instead.
        let request = stop_request(&handle.session, turn);
        match client
            .submit_with_timeout(&handle.session, &request, CALL_TIMEOUT)
            .map_err(|error| remote_error(&error))
        {
            Ok(()) => Ok(true),
            // refused because the turn ended meanwhile, and the request with
            // it; another client's control is refused alike, and remains.
            Err(error) if error.code == ErrorCode::Conflict => {
                let (_, fresh, cell, revision) =
                    self.observe_fenced(handle, cancel, None, fence)?;
                under_fence(fence, || check_revision(&cell, revision, cancel))?;
                if fresh["turn"].as_str() == Some(turn) {
                    Err(error)
                } else {
                    Ok(false)
                }
            }
            Err(error) => Err(error),
        }
    }
    fn stop(&self, handle: &RemoteHandle, cancel: &AtomicBool) -> Result<()> {
        self.stop_fenced(handle, cancel, None, &unfenced)
    }
    fn stop_before(
        &self,
        handle: &RemoteHandle,
        cancel: &AtomicBool,
        deadline: std::time::Instant,
    ) -> Result<()> {
        self.stop_fenced(handle, cancel, Some(deadline), &unfenced)
    }
    fn stop_fenced(
        &self,
        handle: &RemoteHandle,
        cancel: &AtomicBool,
        deadline: Option<std::time::Instant>,
        fence: &ObservationFence<'_>,
    ) -> Result<()> {
        let deadline = Some(deadline.unwrap_or_else(|| std::time::Instant::now() + CALL_TIMEOUT));
        for attempt in 0..2 {
            let (client, snapshot, cell, revision) =
                self.observe_fenced(handle, cancel, deadline, fence)?;
            #[cfg(test)]
            tests::BEFORE_STOP_CLAIM.with(|hook| {
                if let Some(hook) = hook.take() {
                    hook();
                }
            });
            let superseded = std::cell::Cell::new(false);
            let claim = |action: &mut dyn FnMut()| {
                let mut current = false;
                fence(&mut || {
                    let state = lock(&cell);
                    if state.revision == revision {
                        current = true;
                        action();
                    } else {
                        superseded.set(true);
                    }
                }) && current
            };
            let result = self.stop_observed(
                &ObservationRequest {
                    client: &client,
                    handle,
                    cancel,
                    deadline,
                },
                &snapshot,
                fence,
                &claim,
            );
            if !superseded.get() || attempt == 1 {
                return result;
            }
        }
        unreachable!()
    }
}

impl RemotePool {
    fn stop_observed(
        &self,
        request: &ObservationRequest<'_>,
        snapshot: &Value,
        fence: &ObservationFence<'_>,
        claim: &ObservationFence<'_>,
    ) -> Result<()> {
        let ObservationRequest {
            client,
            handle,
            cancel,
            deadline,
        } = *request;
        under_fence(claim, || check(cancel))?;
        if snapshot["controller"]
            .as_str()
            .is_some_and(|owner| !owner.is_empty() && owner != handle.client)
        {
            return Err(SessionError::conflict(
                "remote child is controlled by another client",
            ));
        }
        // only the task's turn, which an observation names while it runs:
        // a later turn in the child is not the task's to stop.
        let task_ended =
            |observation: &Value| observation["ended"].is_object() || observation["closed"] == true;
        let Some(turn) = snapshot["turn"].as_str() else {
            return if task_ended(snapshot) {
                Ok(())
            } else {
                Err(SessionError::unavailable(
                    "the remote task has no confirmed turn or outcome yet",
                ))
            };
        };
        // claim under the owner fence; the peer independently fences the named turn.
        let timeout = under_fence(claim, || {
            check(cancel)?;
            remaining(deadline)
        })?;
        match client
            .child_interrupt(&handle.session, turn, timeout)
            .map_err(|error| remote_error(&error))
        {
            Ok(()) => check(cancel),
            Err(error) if error.code == ErrorCode::Conflict => {
                let (_, fresh, cell, revision) =
                    self.observe_fenced(handle, cancel, deadline, fence)?;
                if under_fence(fence, || {
                    check(cancel)?;
                    if lock(&cell).revision != revision {
                        return Err(SessionError::unavailable(
                            "remote child observation was superseded",
                        ));
                    }
                    Ok(task_ended(&fresh))
                })? {
                    Ok(())
                } else {
                    Err(error)
                }
            }
            Err(error) => Err(error),
        }
    }
}

fn check_revision(cell: &ObservationCell, revision: u64, cancel: &AtomicBool) -> Result<()> {
    check(cancel)?;
    if lock(cell).revision != revision {
        return Err(SessionError::unavailable(
            "remote child observation was superseded",
        ));
    }
    Ok(())
}

/// Explicit refusals keep their codes; everything else may have taken effect.
fn peer_error(error: &ev_client::Error) -> SessionError {
    let code = match error.code() {
        Some("invalid") => ErrorCode::Invalid,
        Some("not_found") => ErrorCode::NotFound,
        Some("conflict" | "not_controller") => ErrorCode::Conflict,
        Some("unauthorized" | "forbidden") => ErrorCode::Forbidden,
        Some("closed") => ErrorCode::Closed,
        _ => ErrorCode::Unavailable,
    };
    SessionError::new(code, format!("remote session: {error}"))
}

#[cfg(test)]
pub(crate) mod tests;
