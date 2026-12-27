//! Commands: one call to the session's machine.
//!
//! Contract: `Ok` means the server accepted the command and nothing more;
//! what it did shows in the events of the follow. The server answers
//! `not_controller` when another client controls the session. That is
//! reported as [`RequestError::NotController`] and nothing else happens:
//! the command is not sent again and control is not claimed, because
//! taking a session from another client needs the user's confirmation.
//! A confirmed bound interrupt or input can take control atomically with
//! the operation. An uncertain outcome is reported to the caller.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use ev_client::{Error, SubmitOptions, Transport};
use ev_protocol::command::{self, Command as Wire};
use ev_protocol::{Answer, Decision, Input};

use super::{Inner, transport_of};
use crate::directory::SessionKey;
use crate::providers::{ProviderError, ProviderRequest, Providers};
use crate::request::{
    Command, ForkInput, ForkRequest, Forked, GoalCommand, Image, Refreshed, RequestError,
    UploadError, client_error_text,
};
use crate::source::{
    DirectoryError, DirectoryFailure, DocumentImageRequest, FolderRead, FolderRoute,
};

async fn session_transport(
    inner: &Inner,
    machine: &str,
    route: Option<&crate::DirectoryRoute>,
) -> Result<Transport, RequestError> {
    if let Some(route) = route {
        inner
            .registry
            .transport_on_route(machine, route)
            .ok_or_else(|| RequestError::new(crate::source::START_ROUTE_LOST))
    } else {
        transport_of(inner, machine).await
    }
}

pub(super) async fn run(
    inner: Arc<Inner>,
    session: SessionKey,
    command: Command,
    route: Option<crate::DirectoryRoute>,
) -> Result<Option<command::TitleEdit>, RequestError> {
    let transport = session_transport(&inner, &session.machine, route.as_ref()).await?;
    let result = send(&transport, &session.id, command, None).await;
    // the command may have changed the session's summary.
    inner.wake_listings();
    result
}

pub(super) async fn run_labels(
    inner: Arc<Inner>,
    session: SessionKey,
    request: ev_protocol::session_labels::SetLabels,
    route: crate::DirectoryRoute,
) -> Result<ev_protocol::session_labels::Receipt, RequestError> {
    let transport = session_transport(&inner, &session.machine, Some(&route)).await?;
    require_label_support(transport.info().await)?;
    let result = transport
        .set_labels(&session.id, &request)
        .await
        .map_err(|error| failure(&error, true, true));
    inner.wake_listings();
    result
}

/// Use a single capability probe per route and verify that discovery did
/// not replace the endpoint while the probe was in flight. A refusal can
/// be retried after an in-place server upgrade.
async fn input_route(
    inner: &Inner,
    session: &SessionKey,
    binding: Option<&crate::SubmitBinding>,
    guarded_answer: bool,
) -> Result<super::registry::Routed, RequestError> {
    let machine = &session.machine;
    let route = if let Some(binding) = binding {
        let context = &binding.0;
        if context.session != *session {
            return Err(RequestError::new("The selected session changed."));
        }
        let origin = context.origin.as_deref().ok_or_else(|| {
            RequestError::new("The original session connection is unavailable; nothing was sent.")
        })?;
        inner
            .registry
            .submit_route(machine, origin, context.start_route.as_ref())
    } else {
        // A persisted fork outbox can outlive its in-memory registration.
        inner.registry.routed(machine)
    }
    .ok_or_else(|| RequestError::new(crate::source::START_ROUTE_LOST))?;
    let support = route
        .capabilities()
        .await
        .map_err(|error| RequestError::new(&client_error_text(&error)))?;
    if let Err(error) = &support.session_inputs {
        inner.registry.recheck_capabilities(machine, &route);
        return Err(RequestError::new(&client_error_text(error)));
    }
    if !inner.registry.holds_capabilities(machine, &route) {
        return Err(RequestError::new(crate::source::START_ROUTE_LOST));
    }
    if guarded_answer && !support.guarded_answer {
        inner.registry.recheck_capabilities(machine, &route);
        return Err(RequestError::new(
            "Upgrade the server to decline this question safely; nothing was sent",
        ));
    }
    Ok(route)
}

/// Sends a guarded operation to the owner that supplied its snapshot.
pub(super) async fn run_submit(
    inner: Arc<Inner>,
    session: SessionKey,
    command: Command,
    binding: crate::SubmitBinding,
) -> Result<Option<command::Accepted>, RequestError> {
    let expected = binding
        .incarnation()
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| {
            RequestError::new(
                "The session incarnation is unavailable. Start a new session to send input.",
            )
        })?;
    if !matches!(
        command,
        Command::Submit { .. }
            | Command::Steer { .. }
            | Command::PlanQueue { .. }
            | Command::ImplementPlan { .. }
            | Command::Shell { .. }
            | Command::Claim
            | Command::Configure { .. }
            | Command::Planning { .. }
            | Command::Goal(_)
            | Command::Interrupt { .. }
            | Command::DeclineQuestion { .. }
    ) {
        return Err(RequestError::new(
            "This command does not support a session binding.",
        ));
    }
    let guarded_answer = matches!(command, Command::DeclineQuestion { .. });
    let transport = input_route(&inner, &session, Some(&binding), guarded_answer)
        .await?
        .transport;
    let result = if let Command::Planning { enabled } = command {
        planning(&transport, &session.id, enabled, Some(expected))
            .await
            .map(Some)
            .map_err(|error| command_failure(&error, true, true))
    } else {
        send(&transport, &session.id, command, Some(expected))
            .await
            .map(|_| None)
    };
    inner.wake_listings();
    result
}

pub(super) async fn run_planning(
    inner: Arc<Inner>,
    session: SessionKey,
    enabled: bool,
) -> Result<Option<command::Accepted>, RequestError> {
    let transport = transport_of(&inner, &session.machine).await?;
    let result = planning(&transport, &session.id, enabled, None).await;
    inner.wake_listings();
    result
        .map(Some)
        .map_err(|error| command_failure(&error, true, true))
}

/// A failed write that may have reached its owner is not a refusal.
fn failure(error: &Error, switch: bool, unavailable: bool) -> RequestError {
    let text = client_error_text(error);
    let after_send =
        error.write_may_have_succeeded() || (unavailable && error.code() == Some("unavailable"));
    if switch && after_send {
        RequestError::Uncertain(format!("{text}; it may have been accepted").as_str().into())
    } else {
        RequestError::new(&text)
    }
}

/// Saves `meta`. A guarded title save answers the receipt of the title it
/// wrote.
async fn set_meta(
    transport: &Transport,
    session: &str,
    meta: command::Meta,
    guarded_title: bool,
) -> Result<Option<command::TitleEdit>, Error> {
    if guarded_title {
        return transport
            .command(session, &Wire::Meta(meta))
            .await
            .map(|accepted| accepted.title_edit);
    }
    transport.set_meta(session, &meta).await.map(|()| None)
}

/// Sends `command`, moving its text and lists into the wire value: the
/// transport borrows that value for delivery, and for a retry, so
/// nothing is copied on the way.
#[expect(
    clippy::too_many_lines,
    reason = "translate every command in one exhaustive match"
)]
async fn send(
    transport: &Transport,
    session: &str,
    command: Command,
    expected: Option<&str>,
) -> Result<Option<command::TitleEdit>, RequestError> {
    let guarded_title = command.guarded_title();
    let (switch, unavailable) = (command.may_act_unseen(), command.unavailable_is_open());
    let failed = |error| command_failure(&error, switch, unavailable);
    let submit_options = |take_control| SubmitOptions {
        take_control,
        ..expected.into()
    };
    let send_input = async |input, options: SubmitOptions<'_>| {
        submit(transport, session, input, options, failed).await
    };
    match command {
        Command::Submit {
            text,
            id,
            mode,
            attachments,
            take_control,
        } => {
            let input = text_input(id, text, mode.name(), attachments);
            return send_input(input, submit_options(take_control)).await;
        }
        Command::PlanQueue {
            id,
            text,
            lineage,
            expected_planning,
            attachments,
            take_control,
        } => {
            let input = text_input(id, text, ev_protocol::QUEUE, attachments);
            let options = SubmitOptions {
                plan_lineage: Some(&lineage),
                expected_planning: Some(expected_planning),
                ..submit_options(take_control)
            };
            return send_input(input, options).await;
        }
        Command::Steer {
            id,
            text,
            turn,
            attachments,
            take_control,
        } => {
            let mut input = text_input(id, text, ev_protocol::STEER, attachments);
            input.turn = Some(turn.into());
            return send_input(input, submit_options(take_control)).await;
        }
        Command::ImplementPlan { id, plan } => {
            return send_input(plan_input(id, &plan), expected.into()).await;
        }
        Command::Shell { id, command } => {
            let shell = Wire::Shell(command::ShellCommand {
                id,
                command,
                expected_incarnation: expected.map(str::to_owned),
            });
            transport.command(session, &shell).await.map(drop)
        }
        Command::Decide {
            approval,
            approved,
            reason,
        } => {
            let decision = Decision {
                approval,
                approved,
                reason,
            };
            transport.decide(session, &decision).await
        }
        Command::Answer { question, answers } => {
            let answer = Answer {
                question,
                answers,
                reason: String::new(),
                delegated: None,
            };
            transport.answer(session, &answer).await
        }
        Command::DeclineQuestion { question, turn } => {
            let expected_incarnation = expected
                .ok_or_else(|| RequestError::new("Declining requires a bound question."))?;
            let answer = Wire::Answer(command::AnswerCommand {
                question,
                guard: Some(command::AnswerGuard {
                    expected_incarnation: expected_incarnation.into(),
                    turn,
                }),
                take_control: false,
                answers: vec![],
                reason: command::DECLINE_REASON.into(),
            });
            transport.command(session, &answer).await.map(drop)
        }
        Command::QuestionOperation(request) => {
            transport.question_operation(&request).await.map(drop)
        }
        Command::Discard { input } => transport.discard(session, &input).await,
        Command::Configure {
            provider,
            model,
            effort,
        } => configure(transport, session, provider, model, effort, expected).await,
        Command::Interrupt { turn, take_control } => {
            if take_control && expected.is_none() {
                return Err(RequestError::new(
                    "Taking control requires a bound interrupt.",
                ));
            }
            match expected {
                Some(life) => {
                    transport
                        .interrupt_guarded(session, &turn, life, take_control)
                        .await
                }
                None => transport.interrupt(session, &turn).await,
            }
        }
        Command::Claim => claim(transport, session, expected).await,
        Command::SetMeta {
            title,
            description,
            expect_title,
        } => {
            let meta = command::Meta {
                title,
                description,
                expect: expect_title.map(Into::into),
                ..command::Meta::default()
            };
            return set_meta(transport, session, meta, guarded_title)
                .await
                .map_err(failed);
        }
        Command::SetLabels(_) => {
            return Err(RequestError::new(
                "A label edit requires its original session connection.",
            ));
        }
        Command::Goal(goal) => transport
            .command(session, &goal_command(goal, expected))
            .await
            .map(drop),
        Command::Planning { enabled } => planning(transport, session, enabled, expected)
            .await
            .map(drop),
    }
    .map(|()| None)
    .map_err(failed)
}

fn text_input(
    id: String,
    text: String,
    mode: &str,
    attachments: Vec<ev_protocol::Attachment>,
) -> Input {
    Input {
        id,
        text,
        mode: mode.into(),
        attachments,
        ..Input::default()
    }
}

/// Sends one input with its original identity, retaining uncertain outcomes.
async fn submit(
    transport: &Transport,
    session: &str,
    input: Input,
    options: SubmitOptions<'_>,
    failed: impl FnOnce(Error) -> RequestError,
) -> Result<Option<command::TitleEdit>, RequestError> {
    if options.take_control
        && options
            .expected_incarnation
            .is_none_or(|s| s.trim().is_empty())
    {
        return Err(RequestError::new(
            "Taking control requires a bound session incarnation.",
        ));
    }
    transport
        .submit(session, &input, options)
        .await
        .map(|_| None)
        .map_err(|attempt| {
            if attempt.uncertain {
                RequestError::Uncertain(
                    format!(
                        "{}; it may have been accepted",
                        client_error_text(&attempt.error)
                    )
                    .into(),
                )
            } else {
                failed(attempt.error)
            }
        })
}

/// Sends a control claim guarded by the observed incarnation when available.
async fn claim(transport: &Transport, session: &str, expected: Option<&str>) -> Result<(), Error> {
    if let Some(expected) = expected {
        transport
            .command(
                session,
                &Wire::Claim(command::Claim {
                    expected_incarnation: Some(expected.into()),
                }),
            )
            .await
            .map(drop)
    } else {
        transport.claim(session).await
    }
}

fn plan_input(id: String, plan: &ev_protocol::FileContent) -> Input {
    Input {
        id,
        text: ev_protocol::IMPLEMENT_PLAN_TEXT.into(),
        mode: ev_protocol::STEER.into(),
        implementation: Some(ev_protocol::PlanImplementation {
            goal: true,
            version: plan.version.clone(),
            content: plan.content.clone(),
        }),
        ..Input::default()
    }
}

fn command_failure(error: &Error, switch: bool, unavailable: bool) -> RequestError {
    if error.code() == Some("not_controller") && !error.write_may_have_succeeded() {
        // the refusal does not name the client; the hub does.
        RequestError::NotController {
            controller: "".into(),
        }
    } else {
        failure(error, switch, unavailable)
    }
}

async fn configure(
    transport: &Transport,
    session: &str,
    provider: String,
    model: String,
    effort: String,
    expected: Option<&str>,
) -> Result<(), Error> {
    transport
        .command(
            session,
            &Wire::Configure(command::Configure {
                provider,
                model,
                effort,
                expected_incarnation: expected.map(str::to_owned),
            }),
        )
        .await
        .map(drop)
}

async fn planning(
    transport: &Transport,
    session: &str,
    enabled: bool,
    expected: Option<&str>,
) -> Result<command::Accepted, Error> {
    transport
        .command(
            session,
            &Wire::Planning(command::Planning {
                enabled,
                expected_incarnation: expected.map(str::to_owned),
            }),
        )
        .await
}

/// The wire form of a goal change.
fn goal_command(goal: GoalCommand, expected: Option<&str>) -> Wire {
    let guard = |expect| command::GoalGuard {
        expected_incarnation: expected.map(str::to_owned),
        expect: Some(expect),
        take_control: false,
    };
    match goal {
        GoalCommand::Set {
            id,
            objective,
            expect,
            take_control,
        } => Wire::GoalSet(command::GoalSet {
            id,
            objective,
            expected_incarnation: expected.map(str::to_owned),
            token_budget: None,
            expect: Some(expect),
            take_control,
        }),
        GoalCommand::Edit { objective, expect } => Wire::GoalEdit(command::GoalEdit {
            objective,
            expected_incarnation: expected.map(str::to_owned),
            expect: Some(expect),
            ..Default::default()
        }),
        GoalCommand::Pause(expect) => Wire::GoalPause(guard(expect)),
        GoalCommand::Resume(expect) => Wire::GoalResume(guard(expect)),
        GoalCommand::Clear(expect) => Wire::GoalClear(guard(expect)),
    }
}

/// Reads encoded blob bytes through the shared async transport so dropping
/// the returned future also drops the HTTP read.
pub(super) async fn blob(
    inner: Arc<Inner>,
    session: SessionKey,
    reference: Arc<str>,
) -> Result<Arc<[u8]>, RequestError> {
    // both go into a URL path: only the characters of an id and of a hash
    let plain = |text: &str| {
        !text.is_empty()
            && text
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    };
    if !plain(&session.id) || !plain(&reference) {
        return Err(RequestError::new("that is not a blob reference"));
    }
    transport_of(&inner, &session.machine)
        .await?
        .blob(&session.id, &reference)
        .await
        .map_err(|error| RequestError::new(&client_error_text(&error)))
}

async fn client_of(inner: &Inner, machine: &str) -> Result<ev_client::Client, RequestError> {
    if let Some(client) = inner.registry.client(machine) {
        return Ok(client);
    }
    inner.discover_for_request().await;
    inner
        .registry
        .client(machine)
        .ok_or_else(|| RequestError::new(&inner.registry.unknown(machine)))
}

pub(super) async fn phone_pairing(
    inner: Arc<Inner>,
    machine: Arc<str>,
) -> Result<Option<ev_client::pairing::Target>, RequestError> {
    let client = client_of(&inner, &machine).await?;
    if matches!(client.endpoint(), ev_client::Endpoint::Socket(_))
        && client.endpoint() == inner.local.endpoint()
    {
        return client
            .local_pairing_async()
            .await
            .map_err(|_| RequestError::new("Could not get a phone address from this server."));
    }
    Ok(ev_client::pairing::Target::from_endpoint(client.endpoint()))
}

/// The models and efforts the server of `machine` offers.
pub(super) async fn models(
    inner: Arc<Inner>,
    machine: Arc<str>,
) -> Result<ev_client::Models, RequestError> {
    transport_of(&inner, &machine)
        .await?
        .models()
        .await
        .map_err(|error| RequestError::new(&client_error_text(&error)))
}

/// Rediscovers endpoints before checking a machine. The normal discovery
/// path serializes concurrent callers and publishes route changes.
pub(super) async fn refresh_machine(
    inner: Arc<Inner>,
    machine: Arc<str>,
) -> Result<(), RequestError> {
    inner.discover(Duration::ZERO).await;
    if let Some(error) = inner.registry.discovery_error() {
        return Err(RequestError::new(&error));
    }
    let target = inner
        .registry
        .target(&machine)
        .ok_or_else(|| RequestError::new(&inner.registry.unknown(&machine)))?;
    if target.missing_since.is_some() {
        return Err(RequestError::new(&format!(
            "{machine}: not found on the tailnet"
        )));
    }
    inner.wake_listings();
    Ok(())
}

/// What `machine`'s server says of itself.
pub(super) async fn info(
    inner: Arc<Inner>,
    machine: Arc<str>,
) -> Result<ev_client::Info, RequestError> {
    transport_of(&inner, &machine)
        .await?
        .info()
        .await
        .map_err(|error| RequestError::new(&client_error_text(&error)))
}

/// What runs on `machine`'s server's machine.
pub(super) async fn machine_report(
    inner: Arc<Inner>,
    machine: Arc<str>,
) -> Result<ev_client::MachineReport, RequestError> {
    transport_of(&inner, &machine)
        .await?
        .machine()
        .await
        .map_err(|error| RequestError::new(&client_error_text(&error)))
}

/// One question or change for the provider configuration of `machine`'s
/// server. A refusal says whether it was a conflict of revisions.
pub(super) async fn providers(
    inner: Arc<Inner>,
    machine: Arc<str>,
    request: ProviderRequest,
) -> Result<Providers, ProviderError> {
    let write = !matches!(request, ProviderRequest::Read);
    let failed = |error: Error| provider_error(&error, write);
    let transport = transport_of(&inner, &machine)
        .await
        .map_err(|error| ProviderError::new(&error.to_string()))?;
    let snapshot = match request {
        ProviderRequest::Read => transport.provider_settings().await,
        ProviderRequest::Settings { revision, config } => {
            transport.put_provider_settings(&revision, &config).await
        }
        ProviderRequest::Defaults { revision, defaults } => {
            transport.put_provider_defaults(&revision, &defaults).await
        }
        ProviderRequest::Auth {
            revision,
            id,
            source,
            key,
        } => {
            transport
                .set_provider_auth(&revision, &id, source, &key)
                .await
        }
    }
    .map_err(failed)?;
    Ok(Providers {
        snapshot,
        local: machine == inner.registry.local_name(),
    })
}

/// A provider write may have completed even when its answer was lost.
fn provider_error(error: &Error, write: bool) -> ProviderError {
    let uncertain = write && error.write_may_have_succeeded();
    ProviderError {
        conflict: !uncertain && error.code() == Some("conflict"),
        uncertain,
        code: error.code().unwrap_or_default().into(),
        message: client_error_text(error).as_ref().into(),
    }
}

/// Starts a session on `machine`. Asking again with the same id answers
/// the session the first ask made, so a retry after a lost answer is safe.
pub(super) async fn create_session(
    inner: Arc<Inner>,
    machine: Arc<str>,
    route: Option<crate::DirectoryRoute>,
    create: ev_client::Create,
) -> Result<crate::CreatedSession, RequestError> {
    let transport = session_transport(&inner, &machine, route.as_ref()).await?;
    if create.labels.is_some() {
        require_label_support(transport.info().await)?;
        if route.as_ref().is_some_and(|r| !r.is_current()) {
            return Err(RequestError::new(crate::source::START_ROUTE_LOST));
        }
    }
    // a create is safe to ask again under its id, so what can follow the
    // server's act (a lost answer, an unreadable 200, a proxy's word) is
    // uncertain: the session may exist, and a retry answers it
    let info = transport
        .create(&create)
        .await
        .map_err(|error| failure(&error, true, false))?;
    // the new session shows in the directory without waiting for the
    // next listing.
    inner.wake_listings();
    Ok(crate::CreatedSession {
        key: SessionKey {
            machine,
            id: info.id.as_str().into(),
        },
        incarnation: info.incarnation,
    })
}

fn require_label_support(info: Result<ev_client::Info, Error>) -> Result<(), RequestError> {
    let info = info.map_err(|error| failure(&error, false, false))?;
    if info.api != ev_protocol::API
        || !info
            .capabilities
            .iter()
            .any(|cap| cap == ev_protocol::session_labels::CAPABILITY)
    {
        return Err(RequestError::new(
            "This server does not support session labels. Upgrade it or clear the Labels field.",
        ));
    }
    Ok(())
}

pub(super) async fn has_assistant(
    inner: Arc<Inner>,
    machine: Arc<str>,
) -> Result<bool, RequestError> {
    let routed = inner
        .registry
        .routed(&machine)
        .ok_or_else(|| RequestError::new("no route to the machine"))?;
    routed
        .capabilities()
        .await
        .map(|capabilities| capabilities.assistant)
        .map_err(|error| failure(&error, false, false))
}

pub(super) async fn assistant(
    inner: Arc<Inner>,
    machine: Arc<str>,
) -> Result<crate::CreatedSession, RequestError> {
    // asking again answers the same session, so a lost answer is retried
    // like any read
    let info = transport_of(&inner, &machine)
        .await?
        .assistant()
        .await
        .map_err(|error| failure(&error, true, false))?;
    inner.wake_listings();
    Ok(crate::CreatedSession {
        key: SessionKey {
            machine,
            id: info.id.as_str().into(),
        },
        incarnation: info.incarnation,
    })
}

async fn named_route(
    routed: Option<super::registry::Routed>,
) -> Result<Option<super::registry::Routed>, RequestError> {
    let routed = routed.ok_or_else(|| RequestError::new("no route to the machine"))?;
    let supported = routed
        .capabilities()
        .await
        .map_err(|error| failure(&error, false, false))?
        .named_assistants;
    check_named_route(&routed)?;
    Ok(supported.then_some(routed))
}

fn check_named_route(routed: &super::registry::Routed) -> Result<(), RequestError> {
    if routed.current.load(std::sync::atomic::Ordering::Acquire) {
        Ok(())
    } else {
        Err(RequestError::new(
            "machine connection changed; reload the assistant catalog",
        ))
    }
}

// Capture the route at Source invocation, before the future runs on the Hub.
pub(super) fn assistant_catalog(
    inner: &Inner,
    machine: &str,
) -> impl Future<Output = Result<crate::AssistantCatalog, RequestError>> + Send + 'static {
    let routed = inner.registry.routed(machine);
    async move {
        let Some(routed) = named_route(routed).await? else {
            return Ok(None);
        };
        let reply = routed.transport.assistant_catalog().await;
        check_named_route(&routed)?;
        reply
            .map(Some)
            .map_err(|error| failure(&error, false, false))
    }
}

pub(super) fn named_request<T, F: Future<Output = Result<T, Error>> + Send + 'static>(
    inner: &Inner,
    machine: &str,
    request: impl FnOnce(ev_client::Transport) -> F + Send + 'static,
) -> impl Future<Output = Result<T, RequestError>> + Send + 'static {
    let routed = inner.registry.routed(machine);
    async move {
        let routed = named_route(routed)
            .await?
            .ok_or_else(|| RequestError::new("this server does not support named assistants"))?;
        let reply = request(routed.transport.clone()).await;
        check_named_route(&routed).map_err(|_| {
            RequestError::Uncertain(
                "machine connection changed during the request; reload before retrying".into(),
            )
        })?;
        reply.map_err(|error| failure(&error, true, false))
    }
}

pub(super) async fn create_volume_session(
    inner: Arc<Inner>,
    machine: Arc<str>,
    create: ev_client::VolumeSessionCreate,
    route: Option<crate::DirectoryRoute>,
    progress: Box<dyn Fn(&str) + Send>,
) -> Result<crate::CreatedSession, RequestError> {
    let moved = || {
        RequestError::new(
            "The machine connection changed; the original route is no longer available.",
        )
    };
    let client = if route.is_none() {
        Some(client_of(&inner, &machine).await?)
    } else {
        None
    };
    let target = Arc::clone(&machine);
    let registry_owner = Arc::clone(&inner);
    let launch_route = route.clone();
    let answer = tokio::task::spawn_blocking(move || {
        let client = if let Some(route) = &route {
            let registry = &registry_owner.registry;
            let client = registry.client(&target).ok_or_else(moved)?;
            if !route.is_current() || &registry.directory_route(&target) != route {
                return Err(moved());
            }
            client
        } else {
            client.ok_or_else(moved)?
        };
        if create.labels.is_some() {
            require_label_support(client.info())?;
            if route.as_ref().is_some_and(|route| !route.is_current()) {
                return Err(moved());
            }
        }
        client
            .create_volume_session_early(&create, |step| {
                if let Some(step) = step {
                    progress(step);
                }
                std::ops::ControlFlow::Continue(())
            })
            .map_err(|error| volume_failure(&error))
    })
    .await;
    // a missing result can still leave a ready session on the server.
    inner.wake_listings();
    let info = answer.map_err(|_| {
        RequestError::Uncertain("the preparation worker did not return a result".into())
    })??;
    if launch_route.as_ref().is_some_and(|route| {
        !route.is_current() || &inner.registry.directory_route(&machine) != route
    }) {
        return Err(RequestError::Uncertain(
            "the session may be ready on the original route, which is no longer available".into(),
        ));
    }
    Ok(crate::CreatedSession {
        key: SessionKey {
            machine,
            id: info.id.into(),
        },
        incarnation: info.incarnation,
    })
}

/// Asking twice is safe: the server leaves an attempt in progress alone.
pub(super) async fn retry_workspace(
    inner: Arc<Inner>,
    session: SessionKey,
) -> Result<(), RequestError> {
    let client = client_of(&inner, &session.machine).await?;
    tokio::task::spawn_blocking(move || client.retry_workspace(&session.id))
        .await
        .map_err(|_| RequestError::new("the retry did not return a result"))?
        .map_err(|error| failure(&error, false, false))
}

fn volume_failure(error: &Error) -> RequestError {
    // this code is reserved for failure before the volume journal.
    if matches!(error, Error::Refused { status: 503, code, .. } if code == "source_unavailable") {
        RequestError::new(&client_error_text(error))
    } else {
        failure(error, true, true)
    }
}

/// Fork creation and input are independent mutations; neither is replayed here.
pub(super) async fn fork(
    inner: Arc<Inner>,
    source: SessionKey,
    mut request: ForkRequest,
) -> Result<Forked, RequestError> {
    let valid_id = ev_protocol::peer::valid_session;
    if !valid_id(&source.id)
        || !valid_id(&request.target)
        || source.id.as_ref() == request.target
        || request.seq == 0
    {
        return Err(RequestError::new("invalid fork source, target or sequence"));
    }
    let target = SessionKey::new(&source.machine, &request.target);
    let created = request.created;
    let source_incarnation = if created {
        None
    } else {
        Some(
            request
                .source_incarnation
                .take()
                .filter(|s| !s.trim().is_empty())
                .ok_or_else(|| {
                    RequestError::new(
                        "The source session incarnation is unavailable; no fork was created.",
                    )
                })?,
        )
    };
    if let Some(input) = &request.input
        && let Err(error) = input.validate()
    {
        return if created {
            Ok(Forked {
                target,
                incarnation: request.incarnation.clone(),
                first_input: Err(error),
            })
        } else {
            Err(error)
        };
    }
    let prior_incarnation = request.incarnation.clone();
    let work = fork_work(&inner, source, request, source_incarnation);
    let (incarnation, first_input) = match work.await {
        Ok(result) => result,
        Err(error) if created => (prior_incarnation, Err(error)),
        Err(error) => return Err(error),
    };
    Ok(Forked {
        target,
        incarnation,
        first_input,
    })
}

async fn fork_work(
    inner: &Arc<Inner>,
    source: SessionKey,
    request: ForkRequest,
    source_incarnation: Option<String>,
) -> Result<(Option<String>, Result<(), RequestError>), RequestError> {
    if inner.registry.routed(&source.machine).is_none() {
        inner.discover_for_request().await;
    }
    let binding = request
        .source_binding
        .as_ref()
        .filter(|_| source_incarnation.is_some());
    if binding.is_some_and(|b| b.incarnation() != source_incarnation.as_deref()) {
        return Err(RequestError::new("The selected source session changed."));
    }
    let route = input_route(inner, &source, binding, false).await?;
    let client = inner
        .registry
        .client_on_route(&source.machine, &route)
        .ok_or_else(|| RequestError::new(crate::source::START_ROUTE_LOST))?;
    let owner = Arc::clone(inner);
    tokio::task::spawn_blocking(move || {
        let incarnation = if let Some(source_incarnation) = source_incarnation {
            let answer = client.fork_guarded(
                &source.id,
                &request.target,
                request.seq,
                &source_incarnation,
            );
            owner.wake_listings();
            let info = answer.map_err(|error| failure(&error, true, true))?;
            if info.id != request.target {
                return Err(RequestError::Uncertain(
                    "the server did not confirm the requested fork id".into(),
                ));
            }
            info.incarnation
        } else {
            request.incarnation.clone()
        };
        let first_input = match request.input {
            Some(input) => match incarnation.as_deref().filter(|s| !s.trim().is_empty()) {
                Some(expected) => fork_input(&client, &request.target, expected, input),
                None => Err(RequestError::new(
                    "The fork incarnation is unavailable; its first input was not sent.",
                )),
            },
            None => Ok(()),
        };
        Ok((incarnation, first_input))
    })
    .await
    .map_err(|_| RequestError::Uncertain("the fork worker did not return a result".into()))?
}

fn fork_input(
    client: &ev_client::Client,
    target: &str,
    incarnation: &str,
    input: ForkInput,
) -> Result<(), RequestError> {
    let mut attachments = Vec::with_capacity(input.images.len());
    for image in input.images {
        let frozen = image.attachment;
        let mut uploaded = client
            .upload_guarded(target, incarnation, &frozen.mime, &image.bytes, &mut |_| {})
            .map_err(|error| {
                RequestError::new(&format!(
                    "could not upload {} to the fork: {}",
                    frozen.name,
                    client_error_text(&error),
                ))
            })?;
        if uploaded.reference.is_empty() || uploaded.reference != frozen.reference {
            return Err(RequestError::new(&format!(
                "{}: the uploaded image does not match the frozen attachment",
                frozen.name,
            )));
        }
        uploaded.name = frozen.name;
        attachments.push(uploaded);
    }
    // A fresh fork has no controller. The server checks for an already
    // recorded input before checking control, so retry needs no claim either.
    let input = Input {
        id: input.id,
        text: input.text,
        mode: ev_protocol::QUEUE.into(),
        attachments,
        ..Input::default()
    };
    client
        .submit(target, &input, Some(incarnation))
        .map(|_| ())
        .map_err(|error| {
            if error.uncertain {
                RequestError::Uncertain(error.to_string().into())
            } else if error.error.code() == Some("not_controller") {
                RequestError::NotController {
                    controller: "".into(),
                }
            } else {
                failure(&error.error, true, true)
            }
        })
}

/// Reads one nonblocking question card and the target its operations
/// must name.
pub(super) async fn question(
    inner: Arc<Inner>,
    session: SessionKey,
    question: String,
) -> Result<ev_protocol::async_question::Detail, RequestError> {
    let transport = transport_of(&inner, &session.machine).await?;
    transport
        .question(&session.id, &question)
        .await
        .map_err(|error| RequestError::new(&client_error_text(&error)))
}

/// regenerates the label of `session`.
pub(super) async fn refresh_label(
    inner: Arc<Inner>,
    session: SessionKey,
) -> Result<Refreshed, RequestError> {
    let transport = transport_of(&inner, &session.machine).await?;
    let label = transport
        .refresh_label(&session.id)
        .await
        .map_err(|error| RequestError::new(&client_error_text(&error)))?;
    inner.wake_listings();
    Ok(Refreshed {
        label: Arc::new(label),
    })
}

/// The most a stored summary may hold (the server refuses more).
const SUMMARY_BYTES: usize = 16 << 10;

/// One step of an archive: claims control when the user confirmed it,
/// then closes the session. The owner stores a summary: the one it has,
/// else the label routine's, cut to what the server takes.
pub(super) async fn archive(
    inner: Arc<Inner>,
    session: SessionKey,
    step: crate::archive_ops::ArchiveStep,
) -> Result<(), crate::archive_ops::ArchiveError> {
    use crate::archive_ops::{ArchiveError, archive_error, claim_error};
    let transport = transport_of(&inner, &session.machine)
        .await
        .map_err(ArchiveError::Failed)?;
    let info = transport
        .session(&session.id)
        .await
        .map_err(|error| ArchiveError::Failed(RequestError::new(&client_error_text(&error))))?;
    let expected = step.incarnation.as_deref();
    if expected.is_some_and(|id| info.incarnation.as_deref() != Some(id))
        || (info.volume.is_some() && expected.is_none())
    {
        return Err(ArchiveError::Failed(RequestError::new(
            "Session identity changed or is unavailable; refresh before archiving",
        )));
    }
    if step.claim {
        transport
            .command(
                &session.id,
                &Wire::Claim(command::Claim {
                    expected_incarnation: expected.map(str::to_owned),
                }),
            )
            .await
            .map_err(|error| claim_error(&error))?;
    }
    let review = if step.owner {
        // a closed session is archived already: its retry only cleans up,
        // and a review sent now would be written for good, over a summary
        // nobody approved
        if info.status == "closed" {
            None
        } else {
            Some(info.review.unwrap_or_else(|| {
                let summary = info.label.as_ref().map_or("", |l| l.summary.as_str());
                let end = summary.floor_char_boundary(SUMMARY_BYTES);
                ev_client::ArchiveReview {
                    summary: summary[..end].to_owned(),
                    ..ev_client::ArchiveReview::default()
                }
            }))
        }
    } else {
        None
    };
    let close = ev_client::Close {
        review,
        expected_incarnation: expected.map(str::to_owned),
        discard_owned_volume: info.volume.is_some(),
    };
    let closed = transport.close(&session.id, &close).await;
    inner.wake_listings();
    closed.map_err(|error| archive_error(&error))
}

/// Permanently deletes an archived session.
pub(super) async fn delete_session(
    inner: Arc<Inner>,
    session: SessionKey,
) -> Result<(), crate::archive_ops::DeleteError> {
    use crate::archive_ops::{DeleteError, delete_error};
    let transport = transport_of(&inner, &session.machine)
        .await
        .map_err(DeleteError::Failed)?;
    let deleted = transport.delete_session(&session.id).await;
    inner.wake_listings();
    deleted.map_err(|error| delete_error(&error))
}

pub(super) async fn transcript(
    inner: Arc<Inner>,
    session: SessionKey,
    expected: String,
    route: crate::DirectoryRoute,
) -> Result<String, RequestError> {
    let transport = session_transport(&inner, &session.machine, Some(&route)).await?;
    let answer = transport.transcript(&session.id, &expected).await;
    if !route.is_current() {
        return Err(RequestError::new(crate::source::START_ROUTE_LOST));
    }
    answer.map_err(|error| RequestError::new(&client_error_text(&error)))
}

pub(super) async fn records(
    inner: Arc<Inner>,
    session: SessionKey,
    expected: String,
    route: crate::DirectoryRoute,
    after: u64,
) -> Result<bytes::Bytes, RequestError> {
    let transport = session_transport(&inner, &session.machine, Some(&route)).await?;
    let answer = transport.records(&session.id, &expected, after).await;
    if !route.is_current() {
        return Err(RequestError::new(crate::source::START_ROUTE_LOST));
    }
    answer.map_err(|error| RequestError::new(&client_error_text(&error)))
}

fn directory_error(error: &Error) -> DirectoryError {
    let kind = match error {
        Error::Refused { code, .. } if code == ev_protocol::DIRECTORY_BUSY => {
            DirectoryFailure::Busy
        }
        error if error.transient() => DirectoryFailure::Transient,
        _ => DirectoryFailure::Refused,
    };
    DirectoryError::new(kind, RequestError::new(&client_error_text(error)))
}

pub(super) async fn host_directories(
    inner: Arc<Inner>,
    machine: Arc<str>,
    path: String,
) -> Result<crate::HostDirectoryReply, RequestError> {
    transport_of(&inner, &machine).await?;
    let changed = || RequestError::new("The machine connection changed. Retry the folder listing.");
    let transient = |error| DirectoryError::new(DirectoryFailure::Transient, error);
    let mut registry = inner.registry.subscribe();
    let route = inner.registry.routed(&machine).ok_or_else(changed)?;
    let route_lost = async {
        while inner.registry.holds_route(&machine, &route) {
            if registry.changed().await.is_err() {
                break;
            }
        }
    };
    let answer = tokio::select! {
        biased;
        () = route_lost => None,
        answer = route.transport.host_directories(&path) => Some(answer),
    };
    let listing = answer
        .filter(|_| inner.registry.holds_route(&machine, &route))
        .ok_or_else(|| transient(changed()))
        .and_then(|answer| answer.map_err(|error| directory_error(&error)));
    Ok(crate::HostDirectoryReply {
        listing,
        route: Some(crate::DirectoryRoute::new(route.current, registry)),
    })
}

/// One directory of the session's workspace.
pub(super) async fn list_dir(
    inner: Arc<Inner>,
    session: SessionKey,
    path: String,
    refresh: Option<Arc<AtomicU64>>,
) -> Result<FolderRead<ev_protocol::DirectoryListing>, RequestError> {
    let registry = &inner.registry;
    let mut changed = registry.subscribe();
    let moved = || RequestError::new("The machine connection changed. Refresh the folder.");
    let mut route = if let Some(route) = registry.routed(&session.machine) {
        route
    } else {
        transport_of(&inner, &session.machine).await?;
        registry.routed(&session.machine).ok_or_else(moved)?
    };
    // A coalesced caller must not wait on an obsolete endpoint. Carry
    // the same read to one replacement under its existing admission.
    for attempt in 0..2 {
        let route_lost = async {
            while registry.holds_route(&session.machine, &route) {
                if changed.changed().await.is_err() {
                    break;
                }
            }
        };
        let read = async {
            // The first GET can also wait for an admission slot. Sample
            // at dispatch so it covers refreshes that joined while queued.
            let dispatched_refresh = refresh
                .as_ref()
                .map(|refresh| refresh.load(Ordering::Relaxed));
            let answer = route.transport.files(&session.id, &path).await;
            (answer, dispatched_refresh)
        };
        let answer = tokio::select! {
            biased;
            () = route_lost => None,
            answer = read => Some(answer),
        };
        if let Some((answer, dispatched_refresh)) = answer
            && registry.holds_route(&session.machine, &route)
        {
            return Ok(FolderRead {
                answer: answer.map_err(|error| RequestError::new(&client_error_text(&error))),
                current: Some(route.current),
                dispatched_refresh,
            });
        }
        if attempt == 0
            && let Some(replacement) = registry.routed(&session.machine)
        {
            route = replacement;
        } else {
            break;
        }
    }
    // Preserve the obsolete stamp so Desk retires the ticket without
    // applying a connection change as an error from the current server.
    Ok(FolderRead {
        answer: Err(moved()),
        current: Some(route.current),
        dispatched_refresh: None,
    })
}

/// The git status of the names of one directory.
pub(super) async fn file_status(
    inner: Arc<Inner>,
    session: SessionKey,
    path: String,
    listing_route: Option<FolderRoute>,
) -> Result<ev_protocol::DirectoryStatus, RequestError> {
    let transport = if let Some(listing_route) = listing_route {
        inner
            .registry
            .routed(&session.machine)
            .filter(|route| Arc::ptr_eq(&route.current, &listing_route.0))
            .ok_or_else(|| RequestError::new("The listing's machine connection changed."))?
            .transport
    } else {
        transport_of(&inner, &session.machine).await?
    };
    transport
        .file_status(&session.id, &path)
        .await
        .map_err(|error| RequestError::new(&client_error_text(&error)))
}

pub(super) async fn git_review(
    inner: Arc<Inner>,
    machine: Arc<str>,
    query: ev_protocol::git_review::Query,
) -> Result<ev_protocol::git_review::Answer, RequestError> {
    let machine = if machine.is_empty() {
        let name = inner.registry.local_name();
        if inner.registry.routed(&name).is_none() {
            inner.discover_for_request().await;
        }
        inner.registry.local_name()
    } else {
        machine
    };
    transport_of(&inner, &machine).await?;
    let moved = || RequestError::new("The machine connection changed. Refresh the repository.");
    let route = inner.registry.routed(&machine).ok_or_else(moved)?;
    let answer = route.transport.git_review(&query).await;
    if !inner.registry.holds_route(&machine, &route) {
        return Err(moved());
    }
    answer
        .map(|mut answer| {
            use ev_protocol::git_review::Answer;
            match &mut answer {
                Answer::Repository(repo) => repo.machine = machine.to_string(),
                Answer::Checkouts(checkouts) => checkouts.machine = machine.to_string(),
                _ => {}
            }
            answer
        })
        .map_err(|error| RequestError::new(&client_error_text(&error)))
}

#[allow(clippy::too_many_lines)] // one arm per request, each with its fence
pub(super) async fn github_pulls(
    inner: Arc<Inner>,
    machine: Arc<str>,
    request: crate::github_pulls::Request,
) -> Result<crate::github_pulls::Reply, RequestError> {
    use crate::github_pulls::{ConversationFailure, PageRequest, Reply, Request, Scope};
    use ev_protocol::git_review::{Answer, Operation, Query};

    let moved = || RequestError::new("The machine connection changed. Refresh the repository.");
    let client_error = |err| RequestError::new(&client_error_text(&err));
    // an empty machine is this machine, as for `git_review`: a window that
    // names no machine, such as a monitoring window for a local checkout,
    // reads the local server under the name discovery gave it.
    let machine = if machine.is_empty() {
        let name = inner.registry.local_name();
        if inner.registry.routed(&name).is_none() {
            inner.discover_for_request().await;
        }
        inner.registry.local_name()
    } else {
        machine
    };
    transport_of(&inner, &machine).await?;
    let route = inner.registry.routed(&machine).ok_or_else(moved)?;
    let current = inner.registry.directory_route(&machine);
    if !inner.registry.holds_route(&machine, &route) {
        return Err(moved());
    }
    let reply = match request {
        Request::Resolve(root) => {
            let query = Query {
                root,
                operation: Operation::GitHubRepository,
            };
            match route
                .transport
                .git_review(&query)
                .await
                .map_err(client_error)?
            {
                Answer::GitHubRepository(repository) => Reply::Resolved(Scope {
                    repository,
                    machine: Arc::clone(&machine),
                    route: current,
                }),
                _ => {
                    return Err(RequestError::new(
                        "The server did not resolve a GitHub repository",
                    ));
                }
            }
        }
        Request::Page(scope, page) if scope.machine == machine && scope.route == current => {
            let (page, revalidate, paging) = match page {
                PageRequest::First { revalidate } => (1, revalidate, None),
                PageRequest::More { page, paging } => (page, false, paging),
            };
            match route
                .transport
                .github_pull_page(&scope.repository, page, revalidate, paging.as_deref())
                .await
            {
                Ok(page) => Reply::Page(page),
                Err(error @ Error::Refused { status: 409, .. }) if paging.is_some() => {
                    Reply::PagingConflict(client_error_text(&error).into_owned())
                }
                Err(error) => return Err(client_error(error)),
            }
        }
        Request::Conversation(scope, number)
            if scope.machine == machine && scope.route == current =>
        {
            match route
                .transport
                .github_pull_conversation(&scope.repository, number)
                .await
            {
                Ok(conversation) => Reply::Conversation(Box::new(conversation)),
                // the typed outcome keeps a confirmed miss distinct from a
                // rate limit or a lost connection, which may be retried.
                Err(error) => {
                    Reply::ConversationFailed(ConversationFailure::from_client_error(&error))
                }
            }
        }
        Request::Files(scope, number, page)
            if scope.machine == machine && scope.route == current =>
        {
            Reply::Files(
                route
                    .transport
                    .github_pull_files(&scope.repository, number, page)
                    .await
                    .map_err(client_error)?,
            )
        }
        Request::Operation(scope, id) if scope.machine == machine && scope.route == current => {
            // Not found can mean the first publication has not finished,
            // an older endpoint, or another ledger. It is not evidence of
            // non-delivery, so preserve the original operation id.
            return route
                .transport
                .github_pull_operation(&scope.repository, &id)
                .await
                .map(Reply::Written)
                .map_err(client_error);
        }
        Request::Write(scope, mut write) if scope.machine == machine && scope.route == current => {
            // nothing was sent yet, so a failure to ask is a plain refusal
            let known = route.capabilities().await.map_err(client_error)?;
            if !known.pull_write_viewer {
                write.expected_login = None;
            }
            // the write went out through this route: what became of it is
            // worth hearing even if the route has been replaced since.
            return route
                .transport
                .github_pull_write(&scope.repository, &write)
                .await
                .map(Reply::Written)
                .map_err(|error| failure(&error, true, false));
        }
        _ => return Err(moved()),
    };
    if !inner.registry.holds_route(&machine, &route) {
        return Err(moved());
    }
    Ok(reply)
}

/// The text of one file of the session's workspace.
pub(super) async fn read_file(
    inner: Arc<Inner>,
    session: SessionKey,
    path: String,
) -> Result<ev_protocol::FileContent, crate::FileReadError> {
    transport_of(&inner, &session.machine)
        .await?
        .file(&session.id, &path)
        .await
        .map_err(|error| crate::file::read_error(&error))
}

pub(super) async fn open_file(
    inner: Arc<Inner>,
    session: SessionKey,
    path: String,
) -> crate::OpenFile {
    let unknown = || RequestError::new(&inner.registry.unknown(&session.machine));
    let route = if let Some(route) = inner.registry.routed(&session.machine) {
        route
    } else {
        inner.discover_for_request().await;
        inner
            .registry
            .routed(&session.machine)
            .ok_or_else(unknown)?
    };
    let working = route
        .transport
        .file_working(&session.id, &path)
        .await
        .map_err(|error| crate::file::read_error(&error))?;
    if !inner.registry.holds_route(&session.machine, &route) {
        return Err(RequestError::new("The machine connection changed").into());
    }
    let head = working.head_version.map(|version| {
        let path = working.file.path.clone();
        let fetch: crate::DeferredHead = Box::pin(async move {
            if !inner.registry.holds_route(&session.machine, &route) {
                return None;
            }
            let head = route
                .transport
                .file_head_for(&session.id, &path, &version)
                .await
                .ok()
                .flatten();
            if inner.registry.holds_route(&session.machine, &route) {
                head
            } else {
                None
            }
        });
        fetch
    });
    Ok((working.file, head))
}

pub(super) async fn check_file(
    inner: Arc<Inner>,
    session: SessionKey,
    path: String,
    version: String,
    known_route: Option<crate::FolderRoute>,
) -> Result<crate::file::FileCheck, crate::FileReadError> {
    let route = if let Some(route) = inner.registry.routed_file(&session.machine) {
        route
    } else {
        inner.discover_for_request().await;
        inner
            .registry
            .routed_file(&session.machine)
            .ok_or_else(|| RequestError::new(&inner.registry.unknown(&session.machine)))?
    };
    if route.file_blocked {
        return Err(crate::FileReadError::UpdateRequired);
    }
    let supported = route
        .capabilities()
        .await
        .map_err(|error| crate::file::read_error(&error))?
        .file_read;
    if !inner
        .registry
        .holds_file_capabilities(&session.machine, &route)
    {
        return Err(RequestError::new("The machine connection changed").into());
    }
    if !supported {
        inner.registry.refuse_file_watch(&session.machine, &route);
        return Err(crate::FileReadError::UpdateRequired);
    }
    // background admission may have queued this check while discovery replaced the route.
    let version = if known_route
        .as_ref()
        .is_none_or(|known| Arc::ptr_eq(&known.0, &route.file_current))
    {
        version.as_str()
    } else {
        ""
    };
    let file = route
        .transport
        .file_working_if_changed(&session.id, &path, version)
        .await;
    if !inner
        .registry
        .holds_file_capabilities(&session.machine, &route)
    {
        return Err(RequestError::new("The machine connection changed").into());
    }
    let file = file.map_err(|error| crate::file::read_error(&error))?;
    if file.as_ref().is_some_and(|file| {
        !file.conditional || (!version.is_empty() && file.file.version == version)
    }) {
        inner.registry.refuse_file_watch(&session.machine, &route);
        return Err(crate::FileReadError::UpdateRequired);
    }
    Ok(crate::file::FileCheck {
        file: file.map(|working| working.file),
        current: Some(route.file_current),
    })
}

/// Reads an image from one route, dropping the request if it moves.
pub(super) async fn document_image(
    inner: Arc<Inner>,
    request: DocumentImageRequest,
    expected: Option<crate::DirectoryRoute>,
) -> Result<Arc<[u8]>, RequestError> {
    let DocumentImageRequest {
        session,
        root,
        document,
        path,
    } = request;
    if !root.starts_with('/') || !workspace_image_path(&document) || !workspace_image_path(&path) {
        return Err(RequestError::new(
            "The document has no verified image workspace",
        ));
    }
    let route_changed = || RequestError::new("The machine connection changed");
    if expected.as_ref().is_some_and(|route| !route.is_current()) {
        return Err(route_changed());
    }
    let route = if let Some(route) = inner.registry.routed(&session.machine) {
        route
    } else {
        // reuse the bounded first-discovery path of ordinary reads.
        transport_of(&inner, &session.machine).await?;
        inner
            .registry
            .routed(&session.machine)
            .ok_or_else(route_changed)?
    };
    let mut updates = inner.registry.subscribe();
    // inline feed reads pin the follow endpoint; modal reads pin the registration.
    if expected.as_ref().is_some_and(|expected| {
        !expected.is_current()
            || !(Arc::ptr_eq(&expected.current, &route.origin)
                || Arc::ptr_eq(&expected.current, &route.current))
    }) {
        return Err(route_changed());
    }
    let route_lost = async {
        while inner.registry.holds_route(&session.machine, &route) {
            if updates.changed().await.is_err() {
                return;
            }
        }
    };
    let answer = tokio::select! {
        biased;
        () = route_lost => return Err(route_changed()),
        answer = route.transport.image(&session.id, &root, &path) => answer,
    };
    // the registration may have changed after the wait first polled it.
    if !inner.registry.holds_route(&session.machine, &route) {
        return Err(route_changed());
    }
    answer.map_err(|error| match error {
        Error::Refused { status: 404, .. } => RequestError::new("The image is unavailable"),
        other => RequestError::new(&client_error_text(&other)),
    })
}

fn workspace_image_path(path: &str) -> bool {
    !path.contains(['\\', ':'])
        && !path.chars().any(char::is_control)
        && path
            .split('/')
            .all(|part| !matches!(part, "" | "." | "..") && !part.eq_ignore_ascii_case(".git"))
}

/// Saves a file once. A version conflict reads the file again, so the
/// answer carries what the server has now.
pub(super) async fn save_file(
    inner: Arc<Inner>,
    session: SessionKey,
    file: ev_protocol::FileContent,
) -> Result<ev_protocol::FileContent, crate::SaveError> {
    let transport = transport_of(&inner, &session.machine).await?;
    // the file's own changes show in the next git status, not in a command.
    match transport.save_file(&session.id, &file).await {
        Ok(saved) => Ok(saved),
        Err(error) => match crate::file::save_error(&error) {
            crate::SaveError::Conflict { .. } => {
                let server = transport
                    .file(&session.id, &file.path)
                    .await
                    .ok()
                    .map(Arc::new);
                Err(crate::SaveError::Conflict { server })
            }
            other => Err(other),
        },
    }
}

/// Uploads to the owner that supplied the selected snapshot.
pub(super) async fn upload(
    inner: Arc<Inner>,
    session: SessionKey,
    image: Image,
    progress: Arc<dyn Fn(usize) + Send + Sync>,
    binding: crate::SubmitBinding,
) -> Result<ev_protocol::Attachment, UploadError> {
    let name: Arc<str> = image.name.as_str().into();
    let failed = |reason: &str| UploadError::Failed {
        name: Arc::clone(&name),
        reason: reason.into(),
    };
    let expected = binding
        .incarnation()
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| failed("The session incarnation is unavailable."))?;
    let route = input_route(&inner, &session, Some(&binding), false)
        .await
        .map_err(|error| failed(&error.to_string()))?;
    let mut attachment = route
        .transport
        .upload_guarded(
            &session.id,
            expected,
            &image.mime,
            image.bytes,
            move |sent| progress(sent),
        )
        .await
        .map_err(|error| match error {
            Error::Refused {
                status: 404,
                ref code,
                ..
            } if code.is_empty() => UploadError::Unsupported {
                name: Arc::clone(&name),
            },
            _ => failed(&client_error_text(&error)),
        })?;
    if !inner.registry.holds_capabilities(&session.machine, &route) {
        return Err(failed(crate::source::START_ROUTE_LOST));
    }
    attachment.name = image.name;
    Ok(attachment)
}

#[cfg(test)]
mod provider_tests {
    use super::*;

    fn refused(code: &str) -> Error {
        Error::Refused {
            status: 409,
            code: code.into(),
            text: "refused".into(),
            reason: None,
        }
    }

    /// A card operation lost after it left may have been admitted: the
    /// caller must send the same operation again, so it is never shown
    /// as a refusal it could give up on. A conflict is a refusal.
    #[test]
    fn a_lost_question_operation_is_uncertain_and_a_refusal_is_not() {
        use ev_protocol::async_question::{Action, Request, Target};
        let id = "0123456789abcdef0123456789abcdef";
        let owner: ev_protocol::OwnerDomain =
            serde_json::from_value(serde_json::json!({"server_id": id, "account_id": id}))
                .expect("owner");
        let command = Command::QuestionOperation(Box::new(Request {
            target: Target {
                owner,
                session: id.into(),
                lineage: "l".into(),
                question: id.into(),
            },
            operation_id: id.into(),
            action: Action::Close,
            take_control: false,
        }));
        let (switch, unavailable) = (command.may_act_unseen(), command.unavailable_is_open());
        let cut = Error::Io(std::io::Error::other("connection reset"));
        assert!(failure(&cut, switch, unavailable).is_uncertain());
        assert!(failure(&refused("unavailable"), switch, unavailable).is_uncertain());
        assert!(!failure(&refused("conflict"), switch, unavailable).is_uncertain());
    }

    #[test]
    fn volume_start_distinguishes_source_refusal_from_uncertain_create() {
        let refusal = |code| Error::Refused {
            status: 503,
            code: String::from(code),
            text: "source read failed".into(),
            reason: None,
        };
        assert!(!volume_failure(&refusal("source_unavailable")).is_uncertain());
        for code in ["unavailable", "", "conflict", "not_controller"] {
            assert!(volume_failure(&refusal(code)).is_uncertain(), "{code}");
        }
        for error in [
            Error::Io(std::io::Error::other("reset")),
            Error::Decode("missing result".into()),
        ] {
            assert!(volume_failure(&error).is_uncertain(), "{error}");
        }
    }

    #[test]
    fn coded_server_and_gateway_errors_keep_mutations_uncertain() {
        for status in [408, 429, 500, 502, 503, 504] {
            for code in ["conflict", "not_controller", "internal"] {
                let error = Error::Refused {
                    status,
                    code: code.into(),
                    text: "upstream failure".into(),
                    reason: None,
                };
                assert!(failure(&error, true, false).is_uncertain());
                assert!(command_failure(&error, true, true).is_uncertain());
                let provider = provider_error(&error, true);
                assert!(provider.uncertain && !provider.conflict);
                assert!(!provider_error(&error, false).uncertain);
            }
        }
        let refused = refused("not_controller");
        assert!(matches!(
            command_failure(&refused, true, true),
            RequestError::NotController { .. }
        ));
    }

    #[test]
    fn only_a_write_that_may_have_happened_is_uncertain() {
        let io = || Error::Io(std::io::Error::other("reset"));
        for error in [io(), Error::Decode("x".into()), refused("")] {
            assert!(provider_error(&error, true).uncertain, "{error}");
            assert!(!provider_error(&error, false).uncertain, "a read: {error}");
        }
        // the server said no, in its own words: nothing was changed
        for error in [refused("forbidden"), Error::Invalid("url".into())] {
            assert!(!provider_error(&error, true).uncertain, "{error}");
        }
        let conflict = provider_error(&refused("conflict"), true);
        assert!(conflict.conflict && !conflict.uncertain);
    }
}
