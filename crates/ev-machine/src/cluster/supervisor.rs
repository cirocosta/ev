//! Bounded single-owner lifecycle coordinator. Accepted operations outlive callers.
//!
//! One append and one effect may be outstanding. Physical sync, asset hashing,
//! process startup and joins run outside command handling. Normal status stays
//! fenced: this owner never emits guest Ready or authorizes session admission.

use super::journal::Journal;
use super::launch::Launch;
use crate::{Error, runtime};
use ev_protocol::machine::{
    Event, Failure, Phase, Run, Start, Started, State, Stop, Stopped, Transition, runtime_id,
};
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use tokio::sync::{mpsc, oneshot, watch};
use tokio_util::sync::CancellationToken;

type Result<T> = std::result::Result<T, Arc<Error>>;
type Work<T> = Pin<Box<dyn Future<Output = std::result::Result<T, Error>> + Send>>;

// these are the concrete persistence/effect seams needed by fault tests, not an
// embedding plugin API. Production always uses Journal and prepared Launch.
trait Log: Send {
    fn state(&self) -> State;
    fn append(&mut self, transition: Transition) -> std::result::Result<(), Error>;
    fn poisoned(&self) -> bool;
    fn close(self: Box<Self>) -> std::result::Result<(), Error>;
}
impl Log for Journal {
    fn state(&self) -> State {
        self.state().clone()
    }
    fn append(&mut self, transition: Transition) -> std::result::Result<(), Error> {
        self.append(transition)
    }
    fn poisoned(&self) -> bool {
        self.is_poisoned()
    }
    fn close(self: Box<Self>) -> std::result::Result<(), Error> {
        (*self).close()
    }
}
trait Effects: Send + Sync {
    fn prepare(
        self: Arc<Self>,
        state: State,
        operation: String,
        cancel: CancellationToken,
    ) -> Work<Start>;
    fn start(self: Arc<Self>, state: State, cancel: CancellationToken) -> Work<runtime::Runtime>;
    fn verify(self: Arc<Self>, state: State) -> Work<()>;
}
impl Effects for Launch {
    fn prepare(
        self: Arc<Self>,
        state: State,
        operation: String,
        cancel: CancellationToken,
    ) -> Work<Start> {
        Box::pin(async move { Launch::prepare(&self, state, operation, cancel).await })
    }
    fn start(self: Arc<Self>, state: State, cancel: CancellationToken) -> Work<runtime::Runtime> {
        Box::pin(async move { Launch::start(&self, state, cancel).await })
    }
    fn verify(self: Arc<Self>, state: State) -> Work<()> {
        Box::pin(async move {
            tokio::task::spawn_blocking(move || {
                self.verify_stopped(&state, &CancellationToken::new())
            })
            .await
            .map_err(|e| Error::Worker(e.to_string()))?
        })
    }
}
#[derive(Clone, Debug)]
pub struct Status {
    pub recorded: State,
    pub fenced: bool,
    pub pending: bool,
    pub stop_pending: bool,
    pub error: Option<Arc<Error>>,
}
#[derive(Clone)]
pub struct Supervisor {
    commands: mpsc::Sender<Command>,
    done: watch::Receiver<Option<Result<()>>>,
    #[cfg(test)]
    inject: mpsc::Sender<EffectResult>,
}
enum Request {
    Status,
    Start { operation: String, previous: u64 },
    Stop(Stop),
    Close,
}
struct Command {
    request: Request,
    reply: Option<oneshot::Sender<Result<Status>>>,
}
impl Supervisor {
    /// Transfers journal/launch ownership. Unresolved replay must be reconciled
    /// separately; construction never adopts or signals a recorded process.
    pub fn new(journal: Journal, launch: Launch) -> std::result::Result<Self, Error> {
        Self::with_effects(Box::new(journal), Arc::new(launch))
    }
    fn with_effects(
        journal: Box<dyn Log>,
        effects: Arc<dyn Effects>,
    ) -> std::result::Result<Self, Error> {
        let state = journal.state();
        if !matches!(state.phase(), Some(Phase::Prepared | Phase::Stopped)) || journal.poisoned() {
            return Err(Error::Owner(
                "reconcile unresolved machine before supervising it",
            ));
        }
        let executor = tokio::runtime::Handle::try_current()
            .map_err(|_| Error::Owner("supervisor requires a running Tokio executor"))?;
        let (commands, receive) = mpsc::channel(16);
        let (done, completion) = watch::channel(None);
        let (journal_tx, mut journal_rx) = mpsc::channel(1);
        let (written_tx, written) = mpsc::channel(1);
        let writer = std::thread::Builder::new()
            .name("ev-machine-journal".into())
            .spawn(move || {
                let mut journal = journal;
                while let Some(transition) = journal_rx.blocking_recv() {
                    let result = journal.append(transition);
                    let message = Written {
                        result,
                        state: journal.state(),
                        poisoned: journal.poisoned(),
                    };
                    if written_tx.blocking_send(message).is_err() {
                        break;
                    }
                }
                journal.close()
            })?;
        let (results, receive_results) = mpsc::channel(2);
        #[cfg(test)]
        let inject = results.clone();
        let owner = Owner {
            commands: receive,
            done,
            state,
            effects,
            journal: Some(journal_tx),
            written,
            writer: Some(writer),
            results,
            receive_results,
            writing: None,
            working: None,
            token: 0,
            extra: 0,
            start: None,
            stop: None,
            prepared: None,
            started: None,
            runtime: None,
            lifetime: None,
            closing: false,
            broken: None,
            diagnostic: None,
            progress: Progress::Unlaunched,
            failed: false,
            exit_seen: false,
        };
        executor.spawn(owner.run());
        Ok(Self {
            commands,
            done: completion,
            #[cfg(test)]
            inject,
        })
    }
    async fn request(&self, request: Request) -> Result<Status> {
        let (reply, receive) = oneshot::channel();
        self.commands
            .send(Command {
                request,
                reply: Some(reply),
            })
            .await
            .map_err(|_| Arc::new(Error::Owner("supervisor closed")))?;
        receive
            .await
            .map_err(|_| Arc::new(Error::Owner("supervisor closed before reply")))?
    }
    pub async fn status(&self) -> Result<Status> {
        self.request(Request::Status).await
    }
    /// Returns after the Start intent is synced, not after boot. Retry the same
    /// operation and previous generation to distinguish acceptance from loss.
    pub async fn start(&self, operation: String, previous_generation: u64) -> Result<Status> {
        self.request(Request::Start {
            operation,
            previous: previous_generation,
        })
        .await
    }
    /// Returns after Stop sync. No runtime termination precedes that sync.
    pub async fn stop(&self, stop: Stop) -> Result<Status> {
        self.request(Request::Stop(stop)).await
    }
    /// Forced ordered stop and join. If authority is already broken, emergency
    /// close may kill its directly owned child without claiming durable stopped.
    /// Canceling this future only stops waiting; accepted close keeps ownership.
    pub async fn close(&self) -> Result<()> {
        if self.done.borrow().is_none() {
            let _ = self.request(Request::Close).await;
        }
        let mut done = self.done.clone();
        loop {
            if let Some(result) = done.borrow().clone() {
                return result;
            }
            done.changed()
                .await
                .map_err(|_| Arc::new(Error::Owner("owner disconnected")))?;
        }
    }
}
struct Written {
    result: std::result::Result<(), Error>,
    state: State,
    poisoned: bool,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Prepare,
    Launch,
    Terminate,
}
struct EffectResult {
    kind: Kind,
    token: u64,
    run: Option<Run>,
    output: Output,
}
enum Output {
    Prepare(std::result::Result<Start, Error>),
    Launch {
        runtime: Option<Arc<runtime::Runtime>>,
        started: std::result::Result<Started, Error>,
    },
    Terminate {
        verify: std::result::Result<(), Error>,
        cleanup: std::result::Result<(), runtime::Error>,
    },
    Discard,
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum Progress {
    Unlaunched,
    Launched,
    VerifiedStopped,
}
struct Owner {
    commands: mpsc::Receiver<Command>,
    done: watch::Sender<Option<Result<()>>>,
    state: State,
    effects: Arc<dyn Effects>,
    journal: Option<mpsc::Sender<Transition>>,
    written: mpsc::Receiver<Written>,
    writer: Option<std::thread::JoinHandle<std::result::Result<(), Error>>>,
    results: mpsc::Sender<EffectResult>,
    receive_results: mpsc::Receiver<EffectResult>,
    writing: Option<Transition>,
    working: Option<Kind>,
    token: u64,
    extra: usize,
    start: Option<Command>,
    stop: Option<Command>,
    prepared: Option<Start>,
    started: Option<Started>,
    runtime: Option<Arc<runtime::Runtime>>,
    lifetime: Option<CancellationToken>,
    closing: bool,
    broken: Option<Arc<Error>>,
    diagnostic: Option<Arc<Error>>,
    progress: Progress,
    failed: bool,
    exit_seen: bool,
}
impl Owner {
    fn snapshot(&self) -> Status {
        Status {
            recorded: self.state.clone(),
            fenced: true,
            pending: self.writing.is_some() || self.working.is_some() || self.extra != 0,
            stop_pending: self.stop.is_some(),
            error: self.broken.clone().or_else(|| self.diagnostic.clone()),
        }
    }
    fn reply(&self, command: &mut Command, error: Option<Arc<Error>>) {
        if let Some(reply) = command.reply.take() {
            let _ = reply.send(error.map_or_else(|| Ok(self.snapshot()), Err));
        }
    }
    fn reply_start(&mut self, error: Option<Arc<Error>>) {
        if let Some(mut c) = self.start.take() {
            self.reply(&mut c, error);
            self.start = Some(c);
        }
    }
    fn reply_stop(&mut self, error: Option<Arc<Error>>) {
        if let Some(mut c) = self.stop.take() {
            self.reply(&mut c, error);
            self.stop = Some(c);
        }
    }
    fn fail(&mut self, error: Error) {
        let error = Arc::new(error);
        self.broken = Some(error.clone());
        self.reply_start(Some(error.clone()));
        self.reply_stop(Some(error));
        self.start = None;
        self.stop = None;
        self.prepared = None;
        self.started = None;
    }
    async fn run(mut self) {
        let mut input_open = true;
        loop {
            self.drive();
            if self.closing
                && self.writing.is_none()
                && self.working.is_none()
                && self.runtime.is_none()
                && self.start.is_none()
                && self.extra == 0
            {
                break;
            }
            let runtime = self.runtime.clone();
            let observe_exit = runtime.is_some() && !self.exit_seen;
            tokio::select! {
                command = self.commands.recv(), if input_open => if let Some(c) = command { self.command(c) } else { input_open=false; self.request_close(); },
                result = self.written.recv(), if self.writing.is_some() => {
                    if let Some(result) = result { self.write_done(result); } else {
                        self.writing = None;
                        self.fail(Error::Owner("journal worker disconnected"));
                    }
                },
                Some(result) = self.receive_results.recv() => self.effect_done(result),
                () = async { if let Some(r) = runtime { let _ = r.wait().await; } }, if observe_exit => {
                    self.exit_seen=true;
                    // a natural exit authorizes observation/verification, not a
                    // signal. Publication remains serialized after pending sync.
                    if self.broken.is_none() && self.working.is_none() { self.terminate(); }
                }
            }
        }
        self.journal.take();
        if let Some(writer) = self.writer.take() {
            match tokio::task::spawn_blocking(move || writer.join()).await {
                Ok(Ok(Ok(()))) => {}
                Ok(Ok(Err(e))) => {
                    if self.broken.is_none() {
                        self.broken = Some(Arc::new(e));
                    }
                }
                _ => {
                    if self.broken.is_none() {
                        self.broken = Some(Arc::new(Error::Owner("journal worker panicked")));
                    }
                }
            }
        }
        self.done
            .send_replace(Some(self.broken.map_or(Ok(()), Err)));
    }
    fn command(&mut self, mut command: Command) {
        match &command.request {
            Request::Status => self.reply(&mut command, None),
            Request::Close => {
                self.request_close();
                self.reply(&mut command, None);
            }
            Request::Start {
                operation,
                previous,
            } => {
                let error =
                    if !crate::fsutil::hex(operation, 32) || *previous == u64::MAX {
                        Some(Error::Owner("invalid start operation or generation"))
                    } else if self.broken.is_some() {
                        self.reply(&mut command, self.broken.clone());
                        return;
                    } else if self.state.start().is_some_and(|s| {
                        s.operation == *operation && s.run.generation == *previous + 1
                    }) {
                        self.reply(&mut command, None);
                        return;
                    } else if self.closing
                        || self.start.is_some()
                        || self.writing.is_some()
                        || self.working.is_some()
                    {
                        Some(Error::Owner("machine lifecycle busy"))
                    } else if self.state.start().map_or(0, |s| s.run.generation) != *previous
                        || !matches!(self.state.phase(), Some(Phase::Prepared | Phase::Stopped))
                    {
                        Some(Error::Owner("start does not match stopped generation"))
                    } else {
                        None
                    };
                if let Some(error) = error {
                    self.reply(&mut command, Some(Arc::new(error)));
                    return;
                }
                let operation = operation.clone();
                self.start = Some(command);
                self.progress = Progress::Unlaunched;
                self.failed = false;
                self.exit_seen = false;
                let token = self.begin(Kind::Prepare);
                let state = self.state.clone();
                let effects = self.effects.clone();
                let results = self.results.clone();
                tokio::spawn(async move {
                    let output = effects
                        .prepare(state, operation, CancellationToken::new())
                        .await;
                    let _ = results
                        .send(EffectResult {
                            kind: Kind::Prepare,
                            token,
                            run: None,
                            output: Output::Prepare(output),
                        })
                        .await;
                });
            }
            Request::Stop(stop) => {
                if self.state.stop() == Some(stop)
                    && matches!(self.state.phase(), Some(Phase::Stopping | Phase::Stopped))
                {
                    self.reply(&mut command, self.broken.clone());
                    return;
                }
                if self.broken.is_some()
                    || self.stop.is_some()
                    || self.pending_run().as_ref() != Some(&stop.run)
                    || !crate::fsutil::hex(&stop.operation, 32)
                    || self.operation() == Some(stop.operation.as_str())
                    || self.state.phase() == Some(Phase::Stopped) && self.start.is_none()
                {
                    self.reply(
                        &mut command,
                        Some(Arc::new(Error::Owner(
                            "stop does not match current operation",
                        ))),
                    );
                    return;
                }
                self.stop = Some(command);
            }
        }
    }
    fn pending_run(&self) -> Option<Run> {
        if let Some(Command {
            request: Request::Start { previous, .. },
            ..
        }) = &self.start
            && self.progress == Progress::Unlaunched
        {
            let generation = previous + 1;
            return Some(Run {
                generation,
                id: runtime_id(&self.state.creation()?.id, generation),
            });
        }
        self.state.start().map(|s| s.run.clone())
    }
    fn operation(&self) -> Option<&str> {
        if self.state.phase() == Some(Phase::Stopping) {
            self.state.stop().map(|s| s.operation.as_str())
        } else if let Some(Command {
            request: Request::Start { operation, .. },
            ..
        }) = &self.start
        {
            Some(operation)
        } else {
            self.state.start().map(|s| s.operation.as_str())
        }
    }
    fn request_close(&mut self) {
        self.closing = true;
        if self.stop.is_none()
            && (self.start.is_some() || self.runtime.is_some())
            && let Some(run) = self.pending_run()
        {
            self.stop = Some(Command {
                request: Request::Stop(Stop {
                    run,
                    operation: uuid::Uuid::new_v4().simple().to_string(),
                }),
                reply: None,
            });
        }
    }
    fn append(&mut self, transition: Transition) {
        let prospective = Event {
            seq: self.state.seq() + 1,
            time_ms: 1,
            transition: transition.clone(),
        };
        if let Err(error) = self.state.apply(&prospective) {
            self.fail(error.into());
            return;
        }
        if self
            .journal
            .as_ref()
            .unwrap()
            .try_send(transition.clone())
            .is_err()
        {
            self.fail(Error::Owner("journal worker unavailable"));
            return;
        }
        self.writing = Some(transition);
    }
    fn drive(&mut self) {
        if self.broken.is_some() {
            if self.closing {
                if let Some(cancel) = &self.lifetime {
                    cancel.cancel();
                }
                if self.runtime.is_some() && self.working.is_none() {
                    self.terminate();
                }
            }
            return;
        }
        if self.writing.is_some() {
            return;
        }
        if let Some(start) = self.prepared.take() {
            self.append(Transition::Start(start));
            return;
        }
        if self.stop.is_some()
            && !matches!(self.state.phase(), Some(Phase::Stopping | Phase::Stopped))
            && self.state.start().is_some()
        {
            if let Request::Stop(stop) = &self.stop.as_ref().unwrap().request {
                self.append(Transition::Stop(stop.clone()));
            }
            return;
        }
        if let Some(started) = self.started.take() {
            self.append(Transition::Started(started));
            return;
        }
        if self.working.is_some() {
            return;
        }
        if self.failed {
            self.failed = false;
            self.append(Transition::Failure(Failure {
                run: self.state.start().map(|s| s.run.clone()),
                operation: self.operation().unwrap().into(),
                message: "worker lifecycle failed; inspect private runtime log".into(),
            }));
            return;
        }
        if self.progress == Progress::VerifiedStopped {
            self.append(Transition::Stopped(Stopped {
                run: self.state.start().unwrap().run.clone(),
                operation: self.operation().unwrap().into(),
                clean: false,
            }));
            return;
        }
        if self.state.phase() == Some(Phase::Stopping)
            || self.runtime.as_ref().is_some_and(|r| r.has_exited())
        {
            self.terminate();
            return;
        }
        if self.state.phase() == Some(Phase::Starting)
            && self.progress == Progress::Unlaunched
            && self.start.is_some()
        {
            self.launch();
        }
    }
    fn write_done(&mut self, result: Written) {
        let Some(transition) = self.writing.take() else {
            self.fail(Error::Owner("unexpected journal completion"));
            return;
        };
        if let Err(error) = result.result {
            if matches!(transition, Transition::Failure(_))
                && matches!(error, Error::Full)
                && !result.poisoned
                && self.progress == Progress::VerifiedStopped
                && result.state == self.state
            {
                self.diagnostic = Some(Arc::new(error));
                return;
            }
            self.fail(error);
            return;
        }
        let event = Event {
            seq: self.state.seq() + 1,
            time_ms: result.state.time_ms(),
            transition: transition.clone(),
        };
        if self.state.apply(&event).ok().as_ref() != Some(&result.state) {
            self.fail(Error::Owner(
                "journal acknowledgement differs from submitted fold",
            ));
            return;
        }
        self.state = result.state;
        match transition {
            Transition::Start(_) => self.reply_start(None),
            Transition::Stop(_) => {
                self.reply_stop(None);
                if self.working == Some(Kind::Launch)
                    && let Some(cancel) = &self.lifetime
                {
                    cancel.cancel();
                }
            }
            Transition::Started(_) => self.start = None,
            Transition::Stopped(_) => {
                self.progress = Progress::Unlaunched;
                self.start = None;
                self.stop = None;
            }
            _ => {}
        }
    }
    fn begin(&mut self, kind: Kind) -> u64 {
        self.working = Some(kind);
        self.token += 1;
        self.token
    }
    fn launch(&mut self) {
        let token = self.begin(Kind::Launch);
        self.progress = Progress::Launched;
        let lifetime = CancellationToken::new();
        self.lifetime = Some(lifetime.clone());
        let state = self.state.clone();
        let effects = self.effects.clone();
        let results = self.results.clone();
        tokio::spawn(async move {
            let run = state.start().unwrap().run.clone();
            let (runtime, started) = match effects.start(state.clone(), lifetime).await {
                Ok(runtime) => {
                    let runtime = Arc::new(runtime);
                    let started = (|| {
                        Ok(Started {
                            run: run.clone(),
                            operation: state.start().unwrap().operation.clone(),
                            supervisor: runtime::observe_process(std::process::id())?,
                            vmm: runtime::observe_process(runtime.pid())?,
                        })
                    })();
                    (Some(runtime), started)
                }
                Err(e) => (None, Err(e)),
            };
            let _ = results
                .send(EffectResult {
                    kind: Kind::Launch,
                    token,
                    run: Some(run),
                    output: Output::Launch { runtime, started },
                })
                .await;
        });
    }
    fn terminate(&mut self) {
        if self.working.is_some() {
            return;
        }
        let token = self.begin(Kind::Terminate);
        let state = self.state.clone();
        let runtime = self.runtime.clone();
        let effects = self.effects.clone();
        let results = self.results.clone();
        tokio::spawn(async move {
            let cleanup = if let Some(runtime) = runtime {
                runtime.close().await
            } else {
                Ok(())
            };
            let run = state.start().map(|s| s.run.clone());
            let verify = effects.verify(state).await;
            let _ = results
                .send(EffectResult {
                    kind: Kind::Terminate,
                    token,
                    run,
                    output: Output::Terminate { verify, cleanup },
                })
                .await;
        });
    }
    fn effect_done(&mut self, result: EffectResult) {
        if matches!(result.output, Output::Discard) {
            self.extra -= 1;
            return;
        }
        if self.working != Some(result.kind)
            || self.token != result.token
            || result.kind != Kind::Prepare
                && result.run.as_ref() != self.state.start().map(|s| &s.run)
        {
            self.fail(Error::Owner("stale or mismatched effect completion"));
            if let Output::Launch {
                runtime: Some(runtime),
                ..
            } = result.output
            {
                self.discard(runtime);
            }
            return;
        }
        self.working = None;
        match result.output {
            Output::Prepare(result) => {
                if self.broken.is_some() {
                    return;
                }
                match result {
                    Ok(start) => {
                        let expected = match self.start.as_ref().map(|c| &c.request) {
                            Some(Request::Start { operation, .. }) => Some(operation),
                            _ => None,
                        };
                        if expected != Some(&start.operation) {
                            self.fail(Error::Owner(
                                "prepared start differs from reserved operation",
                            ));
                            return;
                        }
                        if let Err(e) = self.state.apply(&Event {
                            seq: self.state.seq() + 1,
                            time_ms: 1,
                            transition: Transition::Start(start.clone()),
                        }) {
                            let error = Arc::new(Error::from(e));
                            self.reply_start(Some(error.clone()));
                            self.reply_stop(Some(error));
                            self.start = None;
                            self.stop = None;
                            return;
                        }
                        self.prepared = Some(start);
                    }
                    Err(e) => {
                        let e = Arc::new(e);
                        self.reply_start(Some(e.clone()));
                        self.reply_stop(Some(e));
                        self.start = None;
                        self.stop = None;
                    }
                }
            }
            Output::Launch { runtime, started } => {
                self.runtime = runtime;
                if self.broken.is_some() {
                    return;
                }
                if let Ok(started) = started {
                    self.started = Some(started);
                } else {
                    self.failed = true;
                    self.terminate();
                }
            }
            Output::Terminate { verify, cleanup } => {
                self.runtime = None;
                self.exit_seen = false;
                if let Some(cancel) = self.lifetime.take() {
                    cancel.cancel();
                }
                if self.broken.is_some() {
                    return;
                }
                match verify {
                    Ok(()) => {
                        self.progress = Progress::VerifiedStopped;
                        if cleanup.is_err() {
                            self.failed = true;
                        }
                    }
                    Err(e) => self.fail(e),
                }
            }
            Output::Discard => unreachable!(),
        }
    }
    fn discard(&mut self, runtime: Arc<runtime::Runtime>) {
        if self
            .runtime
            .as_ref()
            .is_some_and(|owned| Arc::ptr_eq(owned, &runtime))
        {
            return;
        }
        self.extra += 1;
        let results = self.results.clone();
        tokio::spawn(async move {
            let _ = runtime.close().await;
            let _ = results
                .send(EffectResult {
                    kind: Kind::Terminate,
                    token: 0,
                    run: None,
                    output: Output::Discard,
                })
                .await;
        });
    }
}

#[cfg(test)]
mod tests;
