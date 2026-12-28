use std::io::{IsTerminal, Read, Write};
use std::ops::ControlFlow;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard, Once, OnceLock, PoisonError, mpsc};
use std::time::{Duration, Instant};

use ev_client::{Client, Create, Endpoint, SessionInfo, Signal};
use ev_protocol::command::{self, Command as SessionCommand};
use ev_protocol::{
    Answer, Input, TYPE_CODEMODE_CALL, TYPE_DISCARD, TYPE_LIVE, TYPE_MESSAGE, TYPE_QUESTION,
    TYPE_STATUS, TYPE_TURN_END,
};

use crate::{
    BUILD, Error, Result, args::Args, paths::Paths, selection::single_line, terminal, turn::Outcome,
};

/// The commands a person may mean; `worker` is not one.
pub(crate) const COMMANDS: &[&str] = &[
    "ask",
    ASSISTANT,
    "assistants",
    "close",
    "decide",
    "dictate",
    "help",
    "interrupt",
    "lisp",
    "machines",
    "mcp",
    "open",
    "pair",
    "questions",
    "remote",
    "restart",
    "resume",
    "schedules",
    "serve",
    "sessions",
    "show",
    "status",
    "steer",
    "stop",
    "top",
    "version",
    "view",
    "volumes",
    "wait",
];

mod git_ignore;
mod turn_control;

/// The command, and the word that names the session wherever an ID can.
const ASSISTANT: &str = "assistant";

const DECIDE_HELP: &str = "decide answers a question, not --help";

fn retired_command(command: &str) -> Result<()> {
    if matches!(command, "compute" | "pod" | "vm" | "worker") {
        return Err(Error::Usage(format!("ev {command} is no longer supported")));
    }
    Ok(())
}

pub fn run(input: &[String]) -> Result<()> {
    if let Some(command) = input.first() {
        retired_command(command)?;
        if matches!(command.as_str(), "help" | "--help" | "-h" | "-help")
            && let Some(topic) = input.get(1)
        {
            retired_command(topic)?;
        }
    }
    // more words make a prompt, as in ev help me fix this: answering that
    // with exit 0 on stdout would pass for the agent's reply.
    let alone = input.len() == 1;
    match input.first().map(String::as_str) {
        Some("version" | "--version" | "-version" | "-v") if alone => {
            writeln!(std::io::stdout(), "ev {BUILD}")?;
            return Ok(());
        }
        Some("help" | "--help" | "-h")
            if alone || input.len() >= 2 && COMMANDS.contains(&input[1].as_str()) =>
        {
            return Err(Error::Help);
        }
        // a question about the word, or a mistaken one: no reason for a paid turn.
        Some("help" | "version") if input.len() == 2 => return Err(Error::Help),
        Some("-help") if alone => return Err(Error::Help),
        Some(command)
            if input.len() == 2
                && COMMANDS.contains(&command)
                && crate::args::help_flag(&input[1]) =>
        {
            return Err(if command == "decide" {
                Error::Usage(DECIDE_HELP.into())
            } else {
                Error::Help
            });
        }
        _ => {}
    }
    let (command, rest) = input
        .split_first()
        .map_or(("", input), |(command, rest)| (command.as_str(), rest));
    match command {
        "serve" => App::serve(rest),
        "status" => App::status(rest),
        "stop" | "restart" => App::stop_server(rest, command == "restart"),
        "remote" => App::remote(rest),
        "pair" => crate::pair::run(rest),
        "open" => App::open(rest),
        "view" => App::view(rest),
        crate::view::APP_SERVER => App::app_server(rest),
        crate::login_path::REFRESH => Ok(crate::login_path::refresh(
            &Paths::find()?.state,
            rest == ["--notify-ready"],
        )?),
        "dictate" => crate::dictate::run(rest),
        "lisp" => crate::lisp::run(rest),
        "ask" => App::ask(rest),
        "assistants" => App::assistants(rest),
        "steer" => App::steer(rest),
        "wait" => turn_control::wait(rest),
        "interrupt" => turn_control::interrupt(rest),
        // its exit status 1 means no, so failures take another, and only
        // a yes exits 0, help included.
        "decide" => App::judge(rest).map_err(|error| match error {
            Error::Help => Error::Usage(DECIDE_HELP.into()),
            Error::Usage(_) | Error::Child(_) | Error::Failed(_) => error,
            error => Error::Failed(error.to_string()),
        }),
        "sessions" => App::sessions(rest),
        "questions" => App::questions(rest),
        "schedules" => {
            let (remote, command) = crate::schedules::parse(rest)?;
            let client = App::find()?.connect_to(&remote, LocalServer::Observe)?;
            command.run(&client)
        }
        "show" => App::show(rest),
        "volumes" => App::volumes(rest),
        "machines" => App::machines(rest),
        "top" => App::top(rest),
        "mcp" => App::mcp(rest),
        "close" => App::close(rest),
        "resume" | ASSISTANT => App::interactive(command, rest),
        _ => App::interactive("", input),
    }
}

#[derive(Clone)]
pub struct App {
    pub paths: Paths,
    pub client_id: String,
}

fn assistant(client: &Client) -> Result<SessionInfo> {
    Ok(client.assistant()?)
}

fn open_assistant(client: &Client) -> Result<SessionInfo> {
    let listed = client.list()?;
    if let Some(session) = listed
        .into_iter()
        .find(|session| session.assistant.is_some() && session.status != "closed")
    {
        return Ok(session);
    }
    Err(Error::Message(
        "no open assistant chapter on the selected server".into(),
    ))
}

/// A session found by reference: the client that reaches it, the session,
/// and the remote it is on, as `--remote` takes it; empty for local.
pub type Located = (Client, SessionInfo, String);

#[derive(Clone, Copy, PartialEq, Eq)]
enum LocalServer {
    UpgradeIdle,
    StartIfMissing,
    Observe,
}

struct ListedSession<'a> {
    machine: &'a str,
    session: SessionInfo,
}

fn session_statuses(args: &Args) -> Result<Vec<&str>> {
    if !args.has("status") {
        return Ok(Vec::new());
    }
    let allowed = ["idle", "running", "question", "closed", "provisioning"];
    let statuses = args.get("status").split(',').collect::<Vec<_>>();
    if statuses.iter().any(|status| !allowed.contains(status)) {
        return Err(Error::Usage(format!(
            "--status must be a comma-separated list of {}",
            allowed.join(",")
        )));
    }
    Ok(statuses)
}

impl ListedSession<'_> {
    fn newest_first(&self, other: &Self) -> std::cmp::Ordering {
        other
            .session
            .updated
            .cmp(&self.session.updated)
            .then_with(|| self.machine.cmp(other.machine))
            .then_with(|| self.session.id.cmp(&other.session.id))
    }

    fn json(&self) -> serde_json::Value {
        let session = &self.session;
        let mut row = serde_json::json!({
            "id": session.id, "machine": self.machine, "parent": session.parent,
            "status": session.status, "updated": session.updated, "cwd": session.cwd,
            "title": session.display_title(),
            "turn": session.turn, "started": session.started, "activity": session.activity,
            "provider": session.provider, "model": session.model, "effort": session.effort,
            "queued": session.queued, "shells": session.shells,
            "last_seq": session.last_seq, "question": session.question,
            "waiting_question": session.waiting_question,
        });
        if let Some(chapter) = &session.assistant {
            row["assistant"] = serde_json::json!(chapter);
        }
        row
    }

    fn write(
        &self,
        out: &mut impl Write,
        layout: Option<&terminal::SessionRows>,
    ) -> std::io::Result<()> {
        let session = &self.session;
        let machine = single_line(self.machine);
        if let Some(layout) = layout {
            return writeln!(out, "{}", layout.render(session, &machine));
        }
        writeln!(
            out,
            "{}\t{machine}\t{}\t{}\t{}\t{}\t{}",
            session.id,
            session
                .parent
                .as_ref()
                .map_or("-", |parent| parent.session.as_str()),
            single_line(&session.status),
            crate::time::session(&session.updated),
            single_line(&session.cwd),
            single_line(session.display_title()),
        )
    }
}

impl App {
    pub(super) fn find() -> Result<Self> {
        Ok(Self {
            paths: Paths::find()?,
            client_id: ev_client::new_client_id("ev-cli"),
        })
    }

    fn serve(input: &[String]) -> Result<()> {
        let args = Args::plain(
            input,
            &["listen"],
            &["tailscale", "tailscale-announce", "mdns"],
        )?;
        let app = Self::find()?;
        no_words(&args)?;
        let mut config = ev_server::Config::new(
            app.paths.state.clone(),
            app.paths.config.clone(),
            std::env::current_dir().map_err(|error| Error::at("the working directory", error))?,
        );
        BUILD.clone_into(&mut config.build);
        config.tailscale = args.has("tailscale").then(|| args.flag("tailscale"));
        config.tailscale_announce = args
            .has("tailscale-announce")
            .then(|| args.flag("tailscale-announce"));
        config.mdns = args.has("mdns").then(|| args.flag("mdns"));
        if !args.get("listen").is_empty() {
            config.listen = Some(
                args.get("listen")
                    .parse()
                    .map_err(|_| Error::Usage("--listen must be an IP address and port".into()))?,
            );
        }
        tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()?
            .block_on(async {
                if let Err(error) = git_ignore::configure().await {
                    say!("ev: could not ignore .ev.local/ globally: {error}");
                }
                ev_server::run(config).await
            })
            .map_err(|error| Error::Message(error.to_string()))
    }

    /// Probe the socket directly. Connecting via the normal startup path
    /// could replace the very build the caller wants to inspect.
    fn status(input: &[String]) -> Result<()> {
        let args = Args::plain(input, &[], &["json"])?;
        no_words(&args)?;
        let app = Self::find().map_err(|error| Error::Failed(error.to_string()))?;
        let json = args.flag("json");
        let client = app.paths.client(&app.client_id);
        let info =
            match client.request_json_with_timeout("GET", "/v1/info", None, Duration::from_secs(3))
            {
                Ok(info) => info,
                Err(error) if crate::paths::absent(&error) => {
                    if json {
                        turn_control::print_json(&serde_json::json!({"running": false}))?;
                    } else {
                        writeln!(std::io::stdout(), "stopped")?;
                    }
                    return Err(Error::Child(1));
                }
                Err(error) => {
                    if error.reason() == Some("provider_settings") {
                        if json {
                            turn_control::print_json(&serde_json::json!({
                                "running": true, "reason": error.reason()
                            }))?;
                        } else {
                            writeln!(std::io::stdout(), "running")?;
                        }
                    }
                    return Err(Error::Failed(Error::from(error).to_string()));
                }
            };
        // a different API can change the shape of any other field.
        let invalid = || Error::Failed("cannot decode the local server's /v1/info reply".into());
        let api = info["api"].as_u64().ok_or_else(invalid)?;
        let build = info["build"].as_str().unwrap_or_default();
        let compatible = api == u64::from(ev_protocol::API);
        let defaults = if compatible {
            use serde::Deserialize as _;
            Some(
                ev_client::Info::deserialize(&info)
                    .map_err(|_| invalid())?
                    .defaults,
            )
        } else {
            None
        };
        if json {
            let mut status = serde_json::json!({
                "running": true, "build": build, "api": api,
                "client_api": ev_protocol::API
            });
            if let Some(work) = defaults {
                status["defaults"] = serde_json::json!(work);
            }
            turn_control::print_json(&status)?;
        } else {
            let mut out = std::io::stdout().lock();
            let field = |s: &str| {
                if s.is_empty() {
                    "-".to_owned()
                } else {
                    single_line(s)
                }
            };
            writeln!(out, "running\t{}\tAPI {api}", field(build))?;
            if let Some(work) = defaults {
                writeln!(
                    out,
                    "work\t{}\t{}\t{}",
                    field(&work.provider),
                    field(&work.model),
                    field(&work.effort)
                )?;
            }
        }
        if !compatible {
            return Err(Error::Failed(format!(
                "local server speaks API {api}, client needs API {}",
                ev_protocol::API
            )));
        }
        Ok(())
    }

    fn stop_server(input: &[String], restart: bool) -> Result<()> {
        let args = Args::plain(input, &[], if restart { &["force"] } else { &[] })?;
        if !restart && let [reference] = args.words.as_slice() {
            let reference =
                if !reference.is_empty() && reference.bytes().all(|b| b.is_ascii_alphanumeric()) {
                    reference.clone()
                } else {
                    format!("-- {}", ev_remote::ssh::shell_quote(reference))
                };
            return Err(Error::Usage(format!(
                "ev stop stops the server; use ev interrupt {reference} to stop a session's turn"
            )));
        }
        no_words(&args)?;
        let app = Self::find()?;
        let client = app.paths.client(&app.client_id);
        if restart {
            app.paths.restart(&client, args.flag("force"))?;
        } else {
            app.paths.stop(&client)?;
        }
        Ok(())
    }

    pub fn connect(&self, remote: &str) -> Result<Client> {
        self.connect_to(remote, LocalServer::UpgradeIdle)
    }

    // replacing a compatible daemon disconnects readers and resets its counters.
    pub(super) fn connect_for_read(&self, remote: &str) -> Result<Client> {
        self.connect_to(remote, LocalServer::StartIfMissing)
    }

    // an attached client can outlive its executable and the original
    // server. never replace a newer daemon from inside that client.
    pub(super) fn local_while_attached(&self, passive: bool) -> Result<Client> {
        self.local(if passive {
            LocalServer::Observe
        } else {
            LocalServer::StartIfMissing
        })
    }

    fn local(&self, mode: LocalServer) -> Result<Client> {
        if mode != LocalServer::Observe {
            return self
                .paths
                .local(&self.client_id, mode == LocalServer::UpgradeIdle);
        }
        // a watcher must never start a daemon or replace a quiet controller's.
        let client = self.paths.client(&self.client_id);
        check(&client)?;
        Ok(client)
    }

    fn connect_to(&self, remote: &str, mode: LocalServer) -> Result<Client> {
        if remote.starts_with("vm:") {
            return Err(Error::Usage("vm: remotes are no longer supported".into()));
        }
        if remote.is_empty() || remote == "local" {
            return match self.local(mode) {
                Err(Error::Client(error)) if mode == LocalServer::Observe && crate::paths::absent(&error) => {
                    Err(Error::Message(
                        "no local server is listening. Run ev serve in another terminal, or pass --remote NAME to watch a configured remote.".into(),
                    ))
                }
                result => result,
            };
        }
        let profiles = ev_client::remotes::Profiles::load(&self.paths.state.join("remotes.json"))?;
        let name = if remote == "default" {
            profiles.default.as_str()
        } else {
            remote
        };
        if name.starts_with("vm:") {
            return Err(Error::Usage("vm: remotes are no longer supported".into()));
        }
        if name.is_empty() {
            return Err(Error::Message("no default remote is configured".into()));
        }
        if let Some(remote) = profiles.remotes.get(name) {
            let client = Client::remote(&remote.url, &remote.token, &self.client_id)?;
            check(&client).map_err(|error| Error::Message(format!("remote {name}: {error}")))?;
            return Ok(client);
        }
        let local = self.local(mode)?;
        let machine = local
            .machines()?
            .into_iter()
            .find(|machine| machine.name == name || machine.name.split('.').next() == Some(name))
            .ok_or_else(|| {
                Error::Message(format!("no machine {name:?}; ev machines lists them"))
            })?;
        if machine.this {
            return Ok(local);
        }
        let client = ev_client::machine_client(&machine, &self.client_id)?;
        check(&client)?;
        Ok(client)
    }

    pub fn locate(&self, args: &Args, reference: &str) -> Result<Located> {
        self.locate_with(args, reference, LocalServer::UpgradeIdle, false)
    }

    pub(super) fn locate_reusing_server(&self, args: &Args, reference: &str) -> Result<Located> {
        self.locate_with(args, reference, LocalServer::StartIfMissing, false)
    }

    /// Finds a session to read. Asking for the assistant can start its next
    /// chapter, which has nothing to read yet: a reader takes the open one.
    pub(super) fn locate_to_read(&self, args: &Args, reference: &str) -> Result<Located> {
        self.locate_with(args, reference, LocalServer::StartIfMissing, true)
    }

    fn locate_with(
        &self,
        args: &Args,
        reference: &str,
        mode: LocalServer,
        reads: bool,
    ) -> Result<Located> {
        // an unset "$ID" in a script must not reach the newest session.
        if reference.is_empty() {
            return Err(Error::Usage(
                "session ID is empty; give an ID, a unique prefix, last, or assistant".into(),
            ));
        }
        let remote = args.get("remote");
        let client = self.connect_to(
            remote,
            if args.flag("observe") {
                LocalServer::Observe
            } else {
                mode
            },
        )?;
        if reference == ASSISTANT {
            let session = if reads || args.flag("observe") {
                open_assistant(&client)?
            } else {
                assistant(&client)?
            };
            return Ok((client, session, remote.to_owned()));
        }
        let cwd = if reference == "last" {
            self.cwd(&client, args)?
        } else {
            String::new()
        };
        Self::locate_from(
            client,
            remote,
            reference,
            (!cwd.is_empty()).then_some(cwd.as_str()),
        )
    }

    fn locate_from(
        client: Client,
        remote: &str,
        reference: &str,
        directory: Option<&str>,
    ) -> Result<Located> {
        let scan_local = if ev_protocol::peer::valid_session(reference) {
            match client.session(reference) {
                Ok(session) => return Ok((client, session, remote.to_owned())),
                Err(ev_client::Error::Refused {
                    status: 404, code, ..
                }) if code == "not_found" => false,
                // The catalogue skips non-journals (such as a directory or
                // symlink at this ID) that the one-row route refuses.
                Err(ev_client::Error::Refused {
                    status: 400,
                    code,
                    text,
                    ..
                }) if code == "invalid" && text == "session journal must be a regular file" => true,
                Err(error) => return Err(error.into()),
            }
        } else {
            true
        };
        if scan_local
            && let Some(session) =
                crate::selection::select(client.list()?, reference, directory, remote)?
        {
            return Ok((client, session, remote.to_owned()));
        }
        if remote.is_empty() && reference != "last" {
            let servers: Vec<_> = ev_client::discover(&client)?
                .into_iter()
                .filter(|server| !server.local)
                .collect();
            let listings = crate::selection::lists(&servers);
            let mut found = listings
                .iter()
                .filter_map(|(server, rows)| Some((server, rows.as_ref().ok()?)))
                .flat_map(|(server, rows)| {
                    rows.iter()
                        .filter(|row| row.id.starts_with(reference))
                        .map(move |row| (server, row))
                });
            if let Some((server, session)) = found.next() {
                if let Some(second) = found.next() {
                    let candidates = [(server, session), second].into_iter().chain(found);
                    return Err(crate::selection::ambiguous(
                        reference,
                        candidates.map(|(server, row)| (server.machine.as_str(), row.id.as_str())),
                        |name| {
                            name != "local"
                                && servers.iter().filter(|s| s.machine == name).count() == 1
                        },
                    ));
                }
                return Ok((
                    server.client.clone(),
                    session.clone(),
                    server.machine.clone(),
                ));
            }
        }
        Err(Error::Message(format!(
            "no session {reference:?}{}",
            directory.map_or(String::new(), |cwd| format!(" in {cwd}"))
        )))
    }

    pub fn create(&self, client: &Client, args: &Args) -> Result<SessionInfo> {
        if args.has("input") {
            return crate::volumes::create(client, args, self.local_client(client));
        }
        let cwd = self.cwd(client, args)?;
        Ok(client.create(&Create {
            id: ev_client::new_input_id(),
            cwd,
            env: self.environment(client),
            provider: args.get("provider").to_owned(),
            model: args.get("model").to_owned(),
            effort: args.get("effort").to_owned(),
            ..Create::default()
        })?)
    }

    pub fn local_client(&self, client: &Client) -> bool {
        matches!(client.endpoint(), Endpoint::Socket(path) if path == &self.paths.state.join("ev.sock"))
    }

    pub fn environment(&self, client: &Client) -> Vec<String> {
        if !self.local_client(client) {
            return Vec::new();
        }
        let path = self.paths.path.as_deref();
        std::env::vars_os()
            .filter_map(|(key, value)| Some((key.into_string().ok()?, value.into_string().ok()?)))
            // an app launch supplies the PATH it resolved, not the one it has.
            .filter(|(key, _)| path.is_none() || key != "PATH")
            .map(|(key, value)| format!("{key}={value}"))
            .chain(path.map(|path| format!("PATH={path}")))
            .collect()
    }

    fn cwd(&self, client: &Client, args: &Args) -> Result<String> {
        let path = args.get("cwd");
        if self.local_client(client) {
            let (relative, named) = if path.is_empty() {
                (".", "the working directory".to_owned())
            } else {
                (path, format!("--cwd {path}"))
            };
            let cwd = Path::new(relative)
                .canonicalize()
                .map_err(|error| Error::at(&named, error))?;
            if !cwd.is_dir() {
                return Err(Error::Message(format!("{named}: not a directory")));
            }
            crate::utf8_path(&cwd)
        } else if path.is_empty() || Path::new(path).is_absolute() {
            Ok(path.to_owned())
        } else {
            Err(Error::Usage(
                "--cwd of a remote session must be an absolute path on the server".into(),
            ))
        }
    }

    fn questions(input: &[String]) -> Result<()> {
        use ev_protocol::async_question::{Action, Request};
        let Some((verb, input)) = input.split_first() else {
            return Err(Error::Help);
        };
        let values: &[&str] = match verb.as_str() {
            "list" | "show" => &["remote"],
            "reply" => &["remote", "target", "operation-id", "answers"],
            "resume" => &["remote", "target", "operation-id", "interrupted-input"],
            "close" => &["remote", "target", "operation-id"],
            _ => {
                return Err(Error::Usage(
                    "questions expects list, show, reply, resume or close".into(),
                ));
            }
        };
        let read = matches!(verb.as_str(), "list" | "show");
        let args = Args::plain(input, values, if read { &[] } else { &["take-control"] })?;
        let app = Self::find()?;
        let output = match (verb.as_str(), args.words.as_slice()) {
            ("list", [session]) => {
                let client = app.connect_to(args.get("remote"), LocalServer::Observe)?;
                serde_json::to_string_pretty(&client.questions(session)?)
            }
            ("show", [session, question]) => {
                let client = app.connect_to(args.get("remote"), LocalServer::Observe)?;
                serde_json::to_string_pretty(&client.question(session, question)?)
            }
            ("reply" | "resume" | "close", []) => {
                let required = |name: &str| {
                    let value = args.get(name);
                    if value.is_empty() { Err(Error::Usage(format!("questions {verb} requires --{name}"))) }
                    else { Ok(value) }
                };
                let operation_id = required("operation-id")?;
                if !ev_protocol::async_question::valid_id(operation_id) {
                    return Err(Error::Usage("--operation-id needs 32 lowercase hexadecimal characters".into()));
                }
                let request = Request {
                    target: read_question_json(required("target")?, 8192)?,
                    operation_id: operation_id.into(),
                    action: match verb.as_str() {
                        "reply" => Action::Reply { answers: read_question_json(required("answers")?, 128 << 10)? },
                        "resume" => Action::Resume { interrupted_input: required("interrupted-input")?.into() },
                        _ => Action::Close,
                    },
                    take_control: args.flag("take-control"),
                };
                let client = app.connect_to(args.get("remote"), LocalServer::Observe)?;
                // legacy cards use the first question ID as lineage. read
                // the actual session guard before a possible takeover.
                let session = request.take_control
                    .then(|| client.session(&request.target.session))
                    .transpose()?;
                let receipt = client.question_operation(&request);
                // even a lost receipt may have taken control. release
                // affects only this process's client ID.
                if let Some(session) = session {
                    release(&client, &session);
                }
                serde_json::to_string_pretty(&receipt?)
            }
            _ => return Err(Error::Usage("questions list needs a session ID; show needs session and question IDs; mutations use --target".into())),
        }.map_err(|error| Error::Message(error.to_string()))?;
        writeln!(std::io::stdout(), "{output}")?;
        Ok(())
    }

    fn ask(input: &[String]) -> Result<()> {
        let args = Args::parse(input, &[], &["json", "stdin", "plan", "detach"])?;
        let app = Self::find()?;
        if args.continues() && args.has("cwd") {
            return Err(Error::Usage(
                "--id continues a session in its own directory; it excludes --cwd".into(),
            ));
        }
        let prompt = session_prompt(&args)?;
        if prompt.is_empty() {
            return Err(Error::Usage(if args.get("id") == ASSISTANT {
                "without a terminal the assistant needs a prompt".into()
            } else {
                "ask requires a prompt".into()
            }));
        }
        let (client, session) = if args.continues() {
            let (client, session, _) = app.locate(&args, args.get("id"))?;
            (client, session)
        } else {
            let client = app.connect(args.get("remote"))?;
            let session = app.create(&client, &args)?;
            (client, session)
        };
        if args.flag("detach") || !args.flag("json") {
            return app.ask_session(&client, &args, &session, &prompt);
        }
        // a script is owed the session from here on, whatever fails.
        *owed() = Some(Outcome::new(&session.id));
        let result = app.ask_session(&client, &args, &session, &prompt);
        let reported = report(&result);
        // a signal since the turn's wait may have printed the object as
        // its own: its watcher owns the exit then too.
        if STOPPING.load(Ordering::Acquire) {
            std::thread::sleep(2 * STOP_WAIT);
        }
        result.and(reported)
    }

    fn steer(input: &[String]) -> Result<()> {
        let mut args = Args::prompt(input, &["remote"], &["json", "stdin"])?;
        if args.words.is_empty() {
            return Err(Error::Usage(
                "steer requires a session ID, prefix, or last".into(),
            ));
        }
        let reference = args.words.remove(0);
        let prompt = session_prompt(&args)?;
        if prompt.is_empty() {
            return Err(Error::Usage("steer requires a prompt".into()));
        }
        let app = Self::find()?;
        let (client, session, machine) = app.locate_to_read(&args, &reference)?;
        match session.status.as_str() {
            "closed" => return Err(Error::Message("the session is closed".into())),
            "idle" => {
                args.set_remote(machine);
                let ask = session_command("ask", &args, &format!("--id {}", session.id));
                let quoted = if prompt.contains(['"', '\\', '$', '`', '!']) {
                    ev_remote::ssh::shell_quote(&prompt)
                } else {
                    format!("\"{prompt}\"")
                };
                let separator = if prompt.starts_with('-') { "-- " } else { "" };
                return Err(Error::Message(format!(
                    "the session is idle; {ask} {separator}{quoted} continues it"
                )));
            }
            _ if session.turn.is_empty() => {
                return Err(Error::Message(format!(
                    "the session's status is {}; there is no running turn to steer",
                    session.status
                )));
            }
            _ => {}
        }
        let input = Input {
            id: ev_client::new_input_id(),
            text: prompt,
            mode: ev_protocol::STEER.into(),
            turn: Some(session.turn.as_str().into()),
            ..Input::default()
        };
        client
            .submit(
                &session.id,
                &input,
                ev_client::SubmitOptions {
                    expected_incarnation: Some(session_incarnation(&session)?),
                    take_control: true,
                    ..Default::default()
                },
            )
            .map_err(|failure| failure.error)?;
        release(&client, &session);
        let mut out = std::io::stdout().lock();
        if args.flag("json") {
            writeln!(
                out,
                "{}",
                serde_json::json!({"session": session.id, "turn": session.turn})
            )?;
        } else {
            writeln!(out, "ev: steered {}", session.id)?;
        }
        Ok(())
    }

    /// Runs `prompt` in the session `ev ask` made or found.
    fn ask_session(
        &self,
        client: &Client,
        args: &Args,
        session: &SessionInfo,
        prompt: &str,
    ) -> Result<()> {
        // the claim refuses a closed session, which no resume brings back.
        if args.continues() && !matches!(session.status.as_str(), "idle" | "closed") {
            return Err(Error::Turn(
                "busy".into(),
                format!(
                    "the session's status is {}; ev ask --id needs it idle; {} shows it",
                    session.status,
                    resume_command(args, &session.id)
                ),
            ));
        }
        // what follows can block, and a signal must not end ev without the
        // object. only past the check above: the watcher interrupts the
        // session, and a busy one runs work that is not this input's.
        if args.flag("json") && !args.flag("detach") {
            watch_signals(client, args, session);
        }
        run_ask(self, client, args, session, prompt)
    }

    /// `ev decide`: an ask whose answer is Jev's, as JSON on stdout.
    fn judge(input: &[String]) -> Result<()> {
        let args = Args::parse(input, &[], &[])?;
        let app = Self::find()?;
        args.check_retry()?;
        let question = words_or_stdin(&args, prompt_from)?;
        if question.is_empty() {
            return Err(Error::Usage("decide requires a question".into()));
        }
        let questions = crate::judge::questions(&question)?;
        let prompt = crate::judge::prompt(&question, &questions)?;
        let client = app.connect(args.get("remote"))?;
        let session = app.create(&client, &args)?;
        let mut transcript = crate::judge::Transcript::default();
        run_turn(&app, &client, &args, &session, &prompt, false, |event| {
            if let Some(text) = transcript.record(event) {
                say!("{text}");
            }
            Ok(())
        })?;
        let judgment = transcript.judgment(&session.id, &questions)?;
        writeln!(std::io::stdout(), "{}", serde_json::to_string(&judgment)?)?;
        if judgment.decision == crate::judge::YES {
            Ok(())
        } else {
            Err(Error::Child(1))
        }
    }

    fn session_servers(&self, remote: &str) -> Result<Vec<ev_client::Server>> {
        let client = self.connect_for_read(remote)?;
        if remote.is_empty() {
            return Ok(ev_client::discover(&client)?);
        }
        Ok(vec![ev_client::Server {
            machine: remote.into(),
            local: self.local_client(&client),
            client,
            host: None,
            build: String::new(),
        }])
    }

    fn sessions(input: &[String]) -> Result<()> {
        if let Some(("delete", rest)) = input
            .split_first()
            .map(|(word, rest)| (word.as_str(), rest))
        {
            return Self::delete_session(rest);
        }
        let args = Args::plain(
            input,
            &["remote", "status", "search", "last"],
            &["top-level", "plain", "json"],
        )?;
        let last_count = args.last_count()?;
        let app = Self::find()?;
        let json = args.flag("json");
        if !json || args.words.len() > 1 {
            no_words(&args)?;
        }
        let search = args.get("search").trim();
        let matches = crate::selection::search_phrase(search);
        let statuses = session_statuses(&args)?;
        let top_level = args.flag("top-level");
        let eligible = |session: &SessionInfo| {
            (statuses.is_empty() || statuses.contains(&session.status.as_str()))
                && (!top_level || session.parent.is_none())
                && (search.is_empty()
                    || matches(&single_line(session.display_title()))
                    || matches(&single_line(&session.cwd)))
        };
        if let [reference] = args.words.as_slice() {
            let (client, session, remote) = app.locate_to_read(&args, reference)?;
            let machine = if remote.is_empty() && app.local_client(&client) {
                client
                    .info()
                    .ok()
                    .map(|info| info.name)
                    .filter(|name| !name.is_empty())
                    .unwrap_or_else(|| "local".into())
            } else {
                remote
            };
            let rows: Vec<_> = eligible(&session)
                .then(|| {
                    ListedSession {
                        machine: &machine,
                        session,
                    }
                    .json()
                })
                .into_iter()
                .collect();
            return turn_control::print_json(&rows);
        }
        app.list_sessions(&args, last_count, eligible)
    }

    fn list_sessions(
        &self,
        args: &Args,
        last_count: Option<usize>,
        eligible: impl Fn(&SessionInfo) -> bool,
    ) -> Result<()> {
        let servers = self.session_servers(args.get("remote"))?;
        let json = args.flag("json");
        let search = args.get("search").trim();
        let top_level = args.flag("top-level");
        let mut out = std::io::stdout().lock();
        let layout = (!json && out.is_terminal() && !args.flag("plain"))
            .then(|| terminal::SessionRows::for_stdout(&out, search));
        if !json && layout.is_none() {
            writeln!(
                out,
                "ID\tMACHINE\tPARENT\tSTATUS\tUPDATED\tDIRECTORY\tTITLE"
            )?;
        }
        let mut recent = Vec::new();
        let mut rows = Vec::new();
        let mut empty = true;
        let status_hint = args.get("status").to_owned();
        let owner_limit = last_count.filter(|_| search.is_empty());
        let list = move |client: &ev_client::Client| {
            client.session_listing(&status_hint, top_level, owner_limit)
        };
        crate::selection::visit_lists(&servers, list, |server, sessions| {
            let listing = match sessions {
                Ok(listing) => listing,
                Err(error) if !server.local => {
                    say!("ev: {}: {}", server.machine, Error::Client(error));
                    return Ok(());
                }
                Err(error) => return Err(error.into()),
            };
            if let Some(error) = listing.incomplete {
                say!(
                    "ev: {}: incomplete session listing: {}",
                    server.machine,
                    Error::Client(error)
                );
            }
            let mut sessions = listing.sessions;
            if last_count.is_none() {
                sessions.sort_by_key(|session| std::cmp::Reverse(session.updated));
            }
            for session in sessions {
                if !eligible(&session) {
                    continue;
                }
                empty = false;
                let row = ListedSession {
                    machine: &server.machine,
                    session,
                };
                if let Some(limit) = last_count {
                    recent.push(row);
                    // discard losing rows in batches, bounding memory and avoiding a full sort.
                    if recent.len() == limit.saturating_mul(2) {
                        recent.select_nth_unstable_by(limit, ListedSession::newest_first);
                        recent.truncate(limit);
                    }
                } else if json {
                    rows.push(row.json());
                } else {
                    row.write(&mut out, layout.as_ref())?;
                }
            }
            Ok::<_, Error>(())
        })?;
        if let Some(limit) = last_count {
            recent.sort_unstable_by(ListedSession::newest_first);
            for row in recent.into_iter().take(limit) {
                if json {
                    rows.push(row.json());
                } else {
                    row.write(&mut out, layout.as_ref())?;
                }
            }
        }
        if json {
            drop(out);
            return turn_control::print_json(&rows);
        }
        if layout.is_some() && empty {
            if !search.is_empty() || top_level || args.has("status") {
                writeln!(out, "No matching sessions.")?;
            } else {
                writeln!(out, "No sessions listed.")?;
            }
        }
        Ok(())
    }

    fn assistants(input: &[String]) -> Result<()> {
        let args = Args::plain(input, &["remote"], &["json"])?;
        no_words(&args)?;
        let client = Self::find()?.connect_for_read(args.get("remote"))?;
        let catalog = client.assistant_catalog()?;
        if args.flag("json") {
            // the full config includes instructions and the revision for edits.
            let rows: Vec<_> = catalog.iter().map(|row| {
                let current = row.current.as_ref().map(|session| serde_json::json!({
                    "id": session.id, "status": session.status,
                    "chapter": session.assistant.as_ref().map(|a| a.chapter),
                }));
                serde_json::json!({"id": row.config.id, "name": row.config.name, "current": current})
            }).collect();
            return turn_control::print_json(&rows);
        }
        let mut out = std::io::stdout().lock();
        for row in catalog {
            let (session, status) = row.current.as_ref().map_or(("-", "no-chapter"), |session| {
                (session.id.as_str(), session.status.as_str())
            });
            writeln!(
                out,
                "{}\t{}\t{}\t{}",
                row.config.id,
                single_line(session),
                single_line(status),
                single_line(&row.config.name),
            )?;
        }
        Ok(())
    }

    fn machines(input: &[String]) -> Result<()> {
        let args = Args::plain(input, &[], &[])?;
        let app = Self::find()?;
        no_words(&args)?;
        let local = app.paths.local(&app.client_id, true)?;
        for machine in local.refresh_machines()? {
            writeln!(
                std::io::stdout(),
                "{}\t{}\t{}\t{}",
                machine.name,
                machine.os,
                machine.build,
                if machine.url.is_empty() {
                    &machine.unix
                } else {
                    &machine.url
                }
            )?;
        }
        Ok(())
    }

    /// Removes a closed session's history and any remaining volume.
    /// A destructive verb names its session: a full ID or a unique
    /// prefix, never `last`, and says which machine it reached.
    fn delete_session(input: &[String]) -> Result<()> {
        let args = Args::plain(input, &["remote"], &["yes"])?;
        let app = Self::find()?;
        let [reference] = args.words.as_slice() else {
            return Err(Error::Usage(
                "sessions delete requires one session ID or unique prefix".into(),
            ));
        };
        if matches!(reference.as_str(), "last" | ASSISTANT) {
            return Err(Error::Usage(format!(
                "sessions delete takes a session ID or unique prefix, not {reference}"
            )));
        }
        let (client, session, machine) = app.locate_to_read(&args, reference)?;
        // locate stops at a local match; a prefix that deletes must be
        // unique on every machine it could reach.
        if args.get("remote").is_empty() && *reference != session.id {
            let servers: Vec<_> = ev_client::discover(&client)?
                .into_iter()
                .filter(|server| !server.local)
                .collect();
            let elsewhere = crate::selection::lists(&servers)
                .into_iter()
                .any(|(_, sessions)| {
                    sessions.is_ok_and(|sessions| {
                        sessions
                            .iter()
                            .any(|s| s.id.starts_with(reference.as_str()))
                    })
                });
            if elsewhere {
                return Err(Error::Usage(format!(
                    "session prefix {reference:?} also matches on another machine; give the full ID"
                )));
            }
        }
        let place = if machine.is_empty() {
            "this machine".to_owned()
        } else {
            format!("machine {machine}")
        };
        let id = &session.id;
        if session.status != "closed" {
            if session.assistant.is_some() {
                return Err(Error::Message("the assistant stays open".into()));
            }
            return Err(Error::Message(format!(
                "session {id} on {place} is open; ev close it first"
            )));
        }
        if !args.flag("yes") {
            if !std::io::stdin().is_terminal() || !std::io::stderr().is_terminal() {
                return Err(Error::Usage(
                    "pass --yes to delete a session without a terminal".into(),
                ));
            }
            let mut err = std::io::stderr();
            write!(
                err,
                "ev: delete session {id} ({}) on {place} and its volume? This cannot be undone. [y/N] ",
                session.display_title()
            )?;
            err.flush()?;
            let mut answer = String::new();
            std::io::stdin().read_line(&mut answer)?;
            if !matches!(answer.trim(), "y" | "Y" | "yes") {
                return Err(Error::Message(format!("session {id} was not deleted")));
            }
        }
        client.delete_session(id)?;
        say!("ev: deleted {id} on {place}");
        Ok(())
    }

    fn close(input: &[String]) -> Result<()> {
        // --cwd chooses the directory whose last session `last` names.
        let args = Args::plain(input, &["remote", "cwd"], &[])?;
        if args.words.len() != 1 {
            return Err(Error::Usage("close requires one session ID".into()));
        }
        // resolving the alias for writing can create or roll a chapter.
        let stays_open = || Error::Message("the assistant stays open".into());
        if args.words[0] == ASSISTANT {
            return Err(stays_open());
        }
        let app = Self::find()?;
        // looking up a chapter by ID must also leave the running daemon
        // and its controllers in place.
        let (client, session, _) = app.locate_to_read(&args, &args.words[0])?;
        if session.assistant.is_some() && session.status != ev_client::SESSION_CLOSED {
            return Err(stays_open());
        }
        let expected = session_incarnation(&session)?;
        let read_archive = || client.session_with_timeout(&session.id, Duration::from_secs(2));
        let replay = session.status == ev_client::SESSION_CLOSED
            && session.archive.as_ref().is_some_and(|a| a.complete);
        if replay {
            // selection may come from a listing. verify the same receipt on the selected machine.
            let row = read_archive()?;
            if row.incarnation.as_deref() != Some(expected)
                || row.status != ev_client::SESSION_CLOSED
                || row.archive != session.archive
                || row.volume != session.volume
                || !row
                    .archive
                    .as_ref()
                    .is_some_and(|a| match a.volume_cleanup.as_deref() {
                        None => true, // older receipts do not attest to removal
                        Some("absent" | "reclaimed") => row.volume.is_some() && !a.keep_workspace,
                        _ => false,
                    })
            {
                return Err(Error::Message(
                    "could not verify the completed archive receipt".into(),
                ));
            }
        } else if session.status == ev_client::SESSION_CLOSED
            && session.volume.is_some()
            && let Some(archive) = &session.archive
            && !archive.complete
            && !archive.keep_workspace
            && matches!(
                archive.volume_cleanup.as_deref(),
                Some("pending" | "retired")
            )
        {
            // A closed session cannot be claimed. Only finish the recorded discard.
            client
                .confirm_archive_cleanup_guarded(&session.id, expected)
                .map_err(|error| {
                    Error::at("could not confirm workspace cleanup", Error::Client(error))
                })?;
        } else if session.status == ev_client::SESSION_CLOSED {
            return Err(Error::Message(
                "could not verify an archive receipt for the closed session".into(),
            ));
        } else {
            claim(&client, &session.id, expected)?;
            client.close(
                &session.id,
                &ev_client::Close {
                    expected_incarnation: Some(expected.to_owned()),
                    discard_owned_volume: session.volume.is_some(),
                    ..Default::default()
                },
            )?;
        }
        say!("ev: closed {}", session.id);
        if session.volume.is_some() {
            // replaying a completed archive preserves its original disposition.
            let archive = if replay {
                session.archive
            } else {
                read_archive()
                    .ok()
                    .filter(|row| {
                        row.incarnation.as_deref() == Some(expected)
                            && row.status == ev_client::SESSION_CLOSED
                    })
                    .and_then(|row| row.archive)
            };
            let message = match archive
                .as_ref()
                .map(|a| (a.complete, a.keep_workspace, a.volume_cleanup.as_deref()))
            {
                Some((true, false, Some("reclaimed" | "absent"))) => {
                    "archive retains conversation history, not the owned workspace"
                }
                Some((true, _, None)) => "archive does not record removal of the owned workspace",
                Some((false, false, Some("pending" | "retired"))) => {
                    "owned workspace cleanup is incomplete"
                }
                _ => "owned workspace cleanup could not be verified",
            };
            say!("ev: {message}");
        }
        Ok(())
    }

    fn interactive(command: &str, input: &[String]) -> Result<()> {
        let terminal = terminal_available();
        // one that reads no keys answers once, as ev ask does.
        if command == ASSISTANT && !terminal {
            keeps_directory(
                command,
                &Args::parse(input, &[], &["json", "stdin", "plan"])?,
            )?;
            let id = ["--id", ASSISTANT].map(str::to_owned);
            return Self::ask(&[&id, input].concat());
        }
        let mut args = if command == "resume" {
            Args::promptless(input, &[], &["compact", "observe"])?
        } else {
            Args::parse(input, &[], &["compact"])?
        };
        if args.flag("observe")
            && ["provider", "model", "effort"]
                .iter()
                .any(|key| args.has(key))
        {
            return Err(Error::Usage(
                "--observe cannot change --provider, --model or --effort".into(),
            ));
        }
        if command.is_empty() {
            args.check_retry()?;
            check_implicit_prompt(&args, terminal)?;
        }
        let app = Self::find()?;
        let (client, session, prompt) = if matches!(command, "resume" | ASSISTANT) {
            if ["input", "id"].iter().any(|flag| args.has(flag)) {
                return Err(Error::Usage(format!(
                    "--input and --id are unsupported for ev {command}"
                )));
            }
            keeps_directory(command, &args)?;
            if !terminal {
                return Err(Error::Message("resume needs a terminal".into()));
            }
            let mut prompt = String::new();
            let reference = if command == ASSISTANT {
                prompt = session_prompt(&args)?;
                ASSISTANT
            } else {
                if args.words.len() > 1 {
                    return Err(Error::Usage("resume accepts at most one session ID".into()));
                }
                args.words.first().map_or("last", String::as_str)
            };
            let (client, mut session, machine) = app.locate(&args, reference)?;
            if let Some(change) = settings_change(&args) {
                configure(&client, &session.id, change, session_incarnation(&session)?)?;
                let updated = client.session(&session.id)?;
                if updated.incarnation != session.incarnation {
                    return Err(Error::Message(
                        "session changed while applying settings".into(),
                    ));
                }
                session = updated;
            }
            args.set_remote(machine);
            (client, session, prompt)
        } else {
            let prompt = session_prompt(&args)?;
            if !terminal && prompt.is_empty() {
                return Err(Error::Message(
                    "the interactive client needs a terminal on stdin and stdout and a TERM other than dumb; pass a prompt, or use ev ask in scripts".into(),
                ));
            }
            let client = app.connect(args.get("remote"))?;
            let session = app.create(&client, &args)?;
            (client, session, prompt)
        };
        if !terminal {
            return run_ask(&app, &client, &args, &session, &prompt);
        }
        terminal::run(&app, client, session, args, prompt)
    }

    fn open(input: &[String]) -> Result<()> {
        let args = Args::plain(input, &[], &[])?;
        let [path] = args.words.as_slice() else {
            return if args.words.is_empty() {
                Self::view(&[])
            } else {
                Err(Error::Usage("use ev open [PATH]".into()))
            };
        };
        let forwarded = local_open_target(path)?;
        let app = Self::find()?;
        #[cfg(target_os = "macos")]
        {
            let executable = std::env::current_exe()?;
            let beside = executable
                .parent()
                .unwrap_or_else(|| Path::new("."))
                .join("ev-view");
            let viewer = if beside.is_file() {
                beside
            } else {
                PathBuf::from("ev-view")
            };
            let mut command = Command::new(viewer);
            app.paths.export(&mut command);
            let status = command
                .env("EV_VIEW_EXEC", "1")
                .arg("__handoff")
                .args(&forwarded)
                .status()?;
            if status.code() != Some(3) {
                return crate::child_exit(status);
            }
        }
        app.start_viewer(&forwarded, false)
    }

    fn view(input: &[String]) -> Result<()> {
        let replace = input.first().is_some_and(|word| word == "--exec");
        let input = if replace { &input[1..] } else { input };
        if input.first().is_some_and(|word| word == "__local") {
            let mut app = Self::find()?;
            if replace {
                app.paths.path = crate::login_path::launch(&app.paths.state);
            }
            return app.start_viewer(input, replace);
        }
        let preview = crate::view::linux_preview(input);
        let launch = if preview {
            None
        } else {
            crate::view::directory_args(input)?
        };
        let mut app = Self::find()?;
        let launch = launch.as_ref().map(crate::view::directory).transpose()?;
        if replace {
            // before the server and the viewer start: both get it.
            app.paths.path = crate::login_path::launch(&app.paths.state);
        }
        if preview {
            // The preview owns its socket selection. Keep launch errors on
            // the caller's terminal, including a missing X11 display.
            return app.start_viewer(input, true);
        }
        let mut forwarded = input.to_vec();
        if crate::view::needs_server(input) {
            let client = app
                .paths
                .local(&app.client_id, !replace && !crate::view::window(input))?;
            if let Some(directory) = launch {
                let session = crate::view::session(&client, &directory, app.environment(&client))?;
                writeln!(
                    std::io::stdout(),
                    "ev session {} on local | {}",
                    session.id,
                    session.cwd
                )?;
                forwarded = vec!["open".into(), "--local".into(), session.id];
            }
        }
        app.start_viewer(&forwarded, replace)
    }

    /// The installed app's launch, run by its viewer off the main thread:
    /// the login shell's `PATH` when the launch asks for it, then the
    /// local server, started when absent and reused, never replaced,
    /// when running.
    fn app_server(input: &[String]) -> Result<()> {
        if !input.is_empty() {
            return Err(Error::Usage(format!(
                "{} takes no arguments",
                crate::view::APP_SERVER
            )));
        }
        let mut app = Self::find()?;
        app.paths.path = crate::login_path::launch(&app.paths.state);
        app.paths.local(&app.client_id, false)?;
        Ok(())
    }

    fn start_viewer(&self, args: &[String], replace: bool) -> Result<()> {
        const VIEWER: &str = "ev-view";
        let executable = std::env::current_exe()?;
        // the CLI inside an installed app hands a monitoring window to Launch
        // Services, which starts the app the way a double click does: another
        // app instance, not a child of this process.
        #[cfg(target_os = "macos")]
        if !replace
            && crate::view::monitor(args)
            && let Some(app) = app_bundle(&executable)
        {
            return opened(launch_command(&app, &self.paths, args).status(), &app);
        }
        let beside = executable
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .join(VIEWER);
        let path = if beside.is_file() {
            beside
        } else {
            PathBuf::from(VIEWER)
        };
        let mut command = Command::new(&path);
        self.paths.export(&mut command);
        if crate::view::linux_preview(args) && std::env::var_os("SDL_VIDEODRIVER").is_none() {
            command.env("SDL_VIDEODRIVER", "x11");
        }
        command
            .args(args)
            .env("EV_BIN", &executable)
            .env_remove("EV_VIEW_EXEC");
        let unstarted = |error: std::io::Error| {
            Error::Message(format!(
                "cannot start {VIEWER}: {error}; install it beside ev or on PATH"
            ))
        };
        if replace {
            command.env("EV_VIEW_EXEC", "1");
            return Err(unstarted(command.exec()));
        }
        if crate::view::window(args) {
            command
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(crate::view::stderr(&self.paths.state))
                .process_group(0)
                .spawn()
                .map_err(unstarted)?;
            return Ok(());
        }
        crate::child_exit(command.status().map_err(unstarted)?)
    }
}

fn local_open_target(path: &str) -> Result<Vec<String>> {
    let resolved = std::fs::canonicalize(path).map_err(|error| Error::at(path, error))?;
    let metadata = resolved
        .metadata()
        .map_err(|error| Error::at(resolved.display(), error))?;
    let kind = if metadata.is_file() {
        "file"
    } else if metadata.is_dir() {
        "directory"
    } else {
        return Err(Error::Message(format!(
            "{}: expected a file or directory",
            resolved.display()
        )));
    };
    Ok(vec![
        "__local".into(),
        kind.into(),
        crate::utf8_path(&resolved)?,
    ])
}

/// The `.app` bundle that contains `executable`, when it is the bundle's own
/// CLI: `<app>/Contents/MacOS/<binary>`.
#[cfg(target_os = "macos")]
fn app_bundle(executable: &Path) -> Option<PathBuf> {
    let macos = executable.parent()?;
    if macos.file_name()? != "MacOS" {
        return None;
    }
    let contents = macos.parent()?;
    if contents.file_name()? != "Contents" {
        return None;
    }
    let app = contents.parent()?;
    (app.extension()? == "app").then(|| app.to_path_buf())
}

/// The command that starts `app` as a new instance with the viewer's
/// arguments. Launch Services gives an app a bare environment, so the
/// directory the viewer's files come from, `HOME`, and the caller's `PATH`
/// travel as `--env`. `EV_LOGIN_PATH=0` keeps the launch from asking a login
/// shell for a `PATH` again: it is the caller's, as `ev view` passes it.
#[cfg(target_os = "macos")]
fn launch_command(app: &Path, paths: &Paths, args: &[String]) -> Command {
    let mut command = Command::new("/usr/bin/open");
    command.arg("-n").arg("-a").arg(app);
    let mut env = Vec::with_capacity(6);
    if let Some(home) = std::env::var_os("HOME") {
        env.push(("HOME".to_owned(), home));
    }
    env.push(("EV_STATE".to_owned(), paths.state.clone().into_os_string()));
    env.push(("EV_HOME".to_owned(), paths.config.clone().into_os_string()));
    env.push((
        "CODEX_HOME".to_owned(),
        paths.codex.clone().into_os_string(),
    ));
    env.push(("EV_LOGIN_PATH".to_owned(), "0".into()));
    let path = paths
        .path
        .clone()
        .map(std::ffi::OsString::from)
        .or_else(|| std::env::var_os("PATH"));
    if let Some(path) = path {
        env.push(("PATH".to_owned(), path));
    }
    for (key, value) in env {
        let mut pair = std::ffi::OsString::from(key);
        pair.push("=");
        pair.push(value);
        command.arg("--env").arg(pair);
    }
    command.arg("--args").args(args);
    command
}

/// How a launch through Launch Services ended: `open` reports before the app
/// draws anything.
#[cfg(target_os = "macos")]
fn opened(status: std::io::Result<std::process::ExitStatus>, app: &Path) -> Result<()> {
    match status {
        Ok(status) if status.success() => Ok(()),
        Ok(status) => Err(Error::Message(format!(
            "cannot open {}: open {status}",
            app.display()
        ))),
        Err(error) => Err(Error::Message(format!(
            "cannot open {}: {error}",
            app.display()
        ))),
    }
}

/// Runs `prompt` and prints each answer as it comes, or with `--json`
/// keeps them for the object `ask` prints.
fn run_ask(
    app: &App,
    client: &Client,
    args: &Args,
    session: &SessionInfo,
    prompt: &str,
) -> Result<()> {
    let json = args.flag("json");
    let plan = args.flag("plan");
    let mut activity = (!json && std::io::stderr().is_terminal()).then(String::new);
    run_turn(app, client, args, session, prompt, plan, |event| {
        if event.kind == TYPE_STATUS {
            if let (Some(last), Some(status)) = (&mut activity, &event.status)
                && *last != status.activity
            {
                last.clone_from(&status.activity);
                if !last.is_empty() {
                    say!("ev: {}", single_line(last));
                }
            }
        } else if json {
            if let Some(outcome) = owed().as_mut() {
                outcome.record(event);
            }
        } else if let Some(text) = crate::turn::final_text(event) {
            writeln!(std::io::stdout(), "{text}")?;
        }
        Ok(())
    })
}

/// The object `ev ask --json` owes stdout, until the ask's end or a
/// signal's watcher takes it to print: the first does, and no other.
static OWED: Mutex<Option<Outcome>> = Mutex::new(None);

fn owed() -> MutexGuard<'static, Option<Outcome>> {
    // a panic elsewhere leaves the object as whole as it was.
    OWED.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Prints the owed object, if any, with how the ask ended.
fn report(result: &Result<()>) -> Result<()> {
    // held through the write: whoever comes second, as a signal about to
    // end ev may, then finds the object written and not only taken.
    let mut owed = owed();
    let Some(mut outcome) = owed.take() else {
        return Ok(());
    };
    match result {
        Ok(()) => {}
        Err(Error::Turn(status, message)) => outcome.fail(status, message.clone()),
        Err(error) => outcome.fail("failed", error.to_string()),
    }
    let mut object = serde_json::to_string(&outcome)?;
    object.push('\n');
    Ok(std::io::stdout().write_all(object.as_bytes())?)
}

/// Prints the owed object, if any, for an ask that `line` on stderr says
/// a signal ended.
fn report_signal(line: &str) {
    let message = line.strip_prefix("ev: ").unwrap_or(line);
    // a stdout that takes no object is past telling.
    let _ = report(&Err(Error::Turn("signal".into(), message.to_owned())));
}

/// Runs `prompt` as one input with no person attending, passing its messages,
/// live status, code-mode calls, and turn ends to `observe`. With `plan`,
/// the session enters Plan mode first.
fn run_turn(
    app: &App,
    client: &Client,
    args: &Args,
    session: &SessionInfo,
    prompt: &str,
    plan: bool,
    observe: impl FnMut(&ev_protocol::Event) -> Result<()>,
) -> Result<()> {
    let resume = resume_command(args, &session.id);
    let input = Input {
        id: ev_client::new_input_id(),
        text: prompt.to_owned(),
        mode: "queue".into(),
        ..Input::default()
    };
    let expected =
        session_incarnation(session).map_err(|error| with_outcome(error, false, &resume))?;
    if args.continues()
        && let Some(change) = settings_change(args)
    {
        configure(client, &session.id, change, expected)?;
    }
    let detach = args.flag("detach");
    if !detach {
        say!("ev: session {}", session.id);
        watch_signals(client, args, session);
    }
    let bound = app.local_client(client).then_some(LOST_SERVER_BOUND);
    let submission = TurnSubmission {
        input: &input,
        plan,
        detach,
        guard: &SUBMIT,
        expected,
    };
    let result = follow_turn(client, &session.id, submission, &resume, bound, observe);
    // the signal's watcher owns the exit; this bound outlives only its death.
    if STOPPING.load(Ordering::Acquire) {
        std::thread::sleep(2 * STOP_WAIT);
    }
    release(client, session);
    result?;
    if detach {
        turn_control::detached(args, &session.id, &input.id)?;
    }
    Ok(())
}

pub(crate) fn session_incarnation(session: &SessionInfo) -> Result<&str> {
    session.incarnation.as_deref().filter(|value| !value.trim().is_empty()).ok_or_else(|| {
        Error::Message("this session has no incarnation. Use ev resume --observe to read it or start a new session".into())
    })
}

/// Applies the session flags over the server's defaults.
pub(crate) fn session_settings(
    client: &Client,
    args: &Args,
    settings: &mut ev_protocol::Settings,
) -> Result<()> {
    if !args.get("provider").is_empty()
        && (args.get("provider") != settings.provider || settings.model.is_empty())
    {
        let models = client.models()?;
        if !models
            .providers
            .iter()
            .any(|provider| provider.name == args.get("provider"))
        {
            return Err(Error::Usage("unknown provider connection".into()));
        }
        settings.model = models
            .of(args.get("provider"))
            .first()
            .cloned()
            .unwrap_or_default();
        if settings.model.is_empty() && args.get("model").is_empty() {
            return Err(Error::Usage(
                "provider has no default model; specify --model".into(),
            ));
        }
    }
    for (field, value) in [
        (&mut settings.provider, args.get("provider")),
        (&mut settings.model, args.get("model")),
        (&mut settings.effort, args.get("effort")),
    ] {
        if !value.is_empty() {
            value.clone_into(field);
        }
    }
    Ok(())
}

fn settings_change(args: &Args) -> Option<command::Configure> {
    let change = command::Configure {
        provider: args.get("provider").to_owned(),
        model: args.get("model").to_owned(),
        effort: args.get("effort").to_owned(),
        ..Default::default()
    };
    (change != command::Configure::default()).then_some(change)
}

pub(crate) fn claim(client: &Client, session: &str, expected: &str) -> Result<()> {
    client.command(
        session,
        &SessionCommand::Claim(command::Claim {
            expected_incarnation: Some(expected.to_owned()),
        }),
    )?;
    Ok(())
}

/// How long ending ev waits for a server to take control back.
const RELEASE_WAIT: Duration = Duration::from_millis(300);

/// Gives up control of a session ev is done with, or the next client would
/// have to take it from a process that is gone. Best effort: an older
/// server refuses the command, and one that is away keeps nobody waiting.
pub(crate) fn release(client: &Client, session: &SessionInfo) {
    let _ = release_soon(client, session).recv_timeout(RELEASE_WAIT);
}

/// As [`release`], without the wait. The receiver ends with the request.
pub(crate) fn release_soon(client: &Client, session: &SessionInfo) -> mpsc::Receiver<()> {
    let (client, id) = (client.clone(), session.id.clone());
    let release = SessionCommand::Release(command::Claim {
        expected_incarnation: session.incarnation.clone(),
    });
    let (sender, done) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = client.command(&id, &release);
        let _ = sender.send(());
    });
    done
}

fn configure(
    client: &Client,
    session: &str,
    mut change: command::Configure,
    expected: &str,
) -> Result<()> {
    change.expected_incarnation = Some(expected.to_owned());
    let change = SessionCommand::Configure(change);
    // Check the provider before taking control. The claim and both
    // configuration attempts must refer to the same session.
    match client.command(session, &change) {
        Err(error) if error.write_refusal_code() == Some("not_controller") => {
            claim(client, session, expected)?;
            client.command(session, &change)?;
        }
        result => {
            result?;
        }
    }
    Ok(())
}

/// Refuses `--cwd` for a session that has a directory: it would be ignored.
fn keeps_directory(command: &str, args: &Args) -> Result<()> {
    if args.has("cwd") {
        return Err(Error::Usage(format!(
            "the session keeps its own directory; ev {command} takes no --cwd"
        )));
    }
    Ok(())
}

fn check(client: &Client) -> Result<()> {
    let info = client.info()?;
    if info.api != ev_protocol::API {
        return Err(Error::Message(format!(
            "server API {} is incompatible with API {}",
            info.api,
            ev_protocol::API
        )));
    }
    Ok(())
}
pub(crate) fn no_words(args: &Args) -> Result<()> {
    if args.words.is_empty() {
        Ok(())
    } else {
        Err(Error::Usage("unexpected positional arguments".into()))
    }
}

/// Leaves questions from this client's input blank.
fn unattended_question(
    client: &Client,
    session: &str,
    question: Option<&ev_protocol::Question>,
    resume: &str,
) -> Result<()> {
    let Some(question) = question else {
        return Ok(());
    };
    match client.answer(
        session,
        &Answer {
            question: question.id.clone(),
            answers: vec![ev_protocol::Reply::default(); question.questions.len()],
            ..Answer::default()
        },
    ) {
        Ok(()) => say!("ev: left a question blank: no one attends this session to answer it"),
        Err(error) if error.write_refusal_code() == Some("not_controller") => {
            say!("ev: another client controls this session; {resume} to respond");
        }
        Err(error) => return Err(error.into()),
    }
    Ok(())
}

/// The command that returns to `session`.
fn read_question_json<T: serde::de::DeserializeOwned>(path: &str, max: u64) -> Result<T> {
    let mut data = Vec::new();
    std::fs::File::open(path)?
        .take(max + 1)
        .read_to_end(&mut data)?;
    if data.len() as u64 > max {
        return Err(Error::Usage(format!(
            "{path}: question JSON exceeds {max} bytes"
        )));
    }
    serde_json::from_slice(&data).map_err(|error| Error::Usage(format!("{path}: {error}")))
}

pub(crate) fn resume_command(args: &Args, session: &str) -> String {
    session_command("resume", args, session)
}

/// `ev VERB` on `session`, naming the remote that holds it.
pub(crate) fn session_command(verb: &str, args: &Args, session: &str) -> String {
    let observe = if verb == "resume" && args.flag("observe") {
        " --observe"
    } else {
        ""
    };
    match args.get("remote") {
        "" => format!("ev {verb}{observe} {session}"),
        remote
            if !remote
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-/:".contains(&b)) =>
        {
            format!(
                "ev {verb} --remote {}{observe} {session}",
                ev_remote::ssh::shell_quote(remote)
            )
        }
        remote => format!("ev {verb} --remote {remote}{observe} {session}"),
    }
}

/// What an interrupted turn left behind: shells outlive turns by design,
/// and the line before this one reads as if everything stopped.
pub(crate) fn shells_left(shells: u32, close: &str) -> Option<String> {
    let running = match shells {
        0 => return None,
        1 => "1 shell".to_owned(),
        count => format!("{count} shells"),
    };
    Some(format!(
        "ev: {running} still running; ask the agent to stop it, or {close} ends the session and its shells"
    ))
}

/// How long a signalled turn gets to stop before ev exits anyway: whoever
/// sent the signal is waiting.
const STOP_WAIT: Duration = Duration::from_secs(3);

/// Set once a signal told this process to stop.
static STOPPING: AtomicBool = AtomicBool::new(false);

/// Run once, by the submit or by a signal ahead of it, so that a signal finds
/// the input sent or never to be, not on its way.
static SUBMIT: Once = Once::new();

/// The input observed as delivered, after the guarded submit.
static DELIVERED_INPUT: OnceLock<String> = OnceLock::new();

/// Starts the watcher of the signals that stop this process's one
/// unattended input. Once: `--json` owes its object from the session on,
/// and so starts it before the turn does.
fn watch_signals(client: &Client, args: &Args, session: &SessionInfo) {
    static WATCHED: Once = Once::new();
    let id = &session.id;
    WATCHED.call_once(|| {
        let resume = resume_command(args, id);
        let close = session_command("close", args, id);
        // with no handler the signal's default action still ends ev.
        let _ = stop_on_signal(client.clone(), session.clone(), resume, close);
    });
}

/// Stopping `ev ask` means stopping its work: a script's Ctrl-C or a supervisor's
/// SIGTERM should not leave a turn spending tokens unseen. A second signal exits
/// without waiting for the server. This thread never writes to stderr or stdout
/// itself, so neither can keep ev alive when blocked.
fn stop_on_signal(
    client: Client,
    session: SessionInfo,
    resume: String,
    close: String,
) -> std::io::Result<()> {
    use tokio::signal::unix::{SignalKind, signal};
    let runtime = crate::current_thread_runtime()?;
    // registered before the caller submits, or a signal would end ev and leave
    // the turn.
    let entered = runtime.enter();
    let listen = |number| -> std::io::Result<_> {
        if ignored(number) {
            return Ok(None);
        }
        signal(SignalKind::from_raw(number)).map(Some)
    };
    let mut interrupt = listen(libc::SIGINT)?;
    let mut terminate = listen(libc::SIGTERM)?;
    drop(entered);
    std::thread::spawn(move || {
        runtime.block_on(async {
            let mut next = async || {
                tokio::select! {
                    () = received(&mut interrupt) => libc::SIGINT,
                    () = received(&mut terminate) => libc::SIGTERM,
                }
            };
            let signal = next().await;
            STOPPING.store(true, Ordering::Release);
            let fallback =
                format!("ev: the input may still be queued or running; {resume} shows it");
            std::thread::spawn(move || {
                let line = stop_turn(&client, &session.id, session.incarnation.as_deref(), &resume, &close).unwrap_or_else(|error| {
                    format!("ev: cannot interrupt the turn: {error}; it may still run; {resume} shows it")
                });
                // the object first: a full stderr must not cost a script it.
                report_signal(&line);
                say!("{line}");
                release(&client, &session);
                die_of(signal);
            });
            let _ = tokio::time::timeout(STOP_WAIT, next()).await;
            // a thread each: either stream may be blocked, and the thread
            // above may hold the object while its stdout is.
            let line = fallback.clone();
            std::thread::spawn(move || report_signal(&line));
            std::thread::spawn(move || say!("{fallback}"));
            // long enough for a stderr that is not full.
            std::thread::sleep(Duration::from_millis(100));
            die_of(signal);
        });
    });
    Ok(())
}

/// Waits for `signal`, which never comes if it is not listened for.
pub(crate) async fn received(signal: &mut Option<tokio::signal::unix::Signal>) {
    match signal {
        Some(signal) => drop(signal.recv().await),
        None => std::future::pending().await,
    }
}

/// Whether ev started with `signal` ignored, as `trap ''` leaves it and as a
/// POSIX shell does for a background job: whoever did so wants the job kept.
#[allow(unsafe_code)]
pub(crate) fn ignored(signal: libc::c_int) -> bool {
    // SAFETY: a null new action only reads the disposition into `action`, for
    // which all zeroes are valid.
    unsafe {
        let mut action: libc::sigaction = std::mem::zeroed();
        libc::sigaction(signal, std::ptr::null(), &raw mut action) == 0
            && action.sa_sigaction == libc::SIG_IGN
    }
}

/// Ends ev as `signal`'s default action would: a shell stops a script only for
/// a child the signal killed, and takes an exit 130 as handled and goes on to
/// the next paid turn.
#[allow(unsafe_code)]
pub(crate) fn die_of(signal: libc::c_int) -> ! {
    // SAFETY: neither call reads or writes memory of this process.
    unsafe {
        libc::signal(signal, libc::SIG_DFL);
        libc::raise(signal);
    }
    std::process::exit(128 + signal)
}

/// Waits out the input's submit and delivery, interrupts until no turn runs,
/// and says what is left. The watcher bounds how long this takes.
fn stop_turn(
    client: &Client,
    session: &str,
    incarnation: Option<&str>,
    resume: &str,
    close: &str,
) -> Result<String> {
    let mut prevented = false;
    SUBMIT.call_once(|| prevented = true);
    if prevented {
        return Ok(format!(
            "ev: input was not submitted; {resume} continues the session"
        ));
    }
    let expected = incarnation
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| {
            Error::Message("the session incarnation is unavailable; cannot safely interrupt".into())
        })?;
    // The signal watcher bounds this wait even if delivery never completes.
    let input = DELIVERED_INPUT.wait();
    stop_delivered_turn(client, session, expected, input, resume, close)
}

fn stop_delivered_turn(
    client: &Client,
    session: &str,
    expected: &str,
    input: &str,
    resume: &str,
    close: &str,
) -> Result<String> {
    loop {
        let sessions = client.list()?;
        let listed = sessions.iter().find(|listed| listed.id == session);
        if let Some(listed) = listed
            && listed.incarnation.as_deref() != Some(expected)
        {
            return Err(Error::Message("the session incarnation changed".into()));
        }
        let Some(running) = listed.filter(|listed| !listed.turn.is_empty()) else {
            let mut report = format!("ev: no turn is running; {resume} continues the session");
            let shells = listed.map_or(0, |listed| listed.shells);
            if let Some(shells) = shells_left(shells, close) {
                report = format!("{report}\n{shells}");
            }
            let children = sessions
                .iter()
                .filter(|child| matches!(&child.parent, Some(parent) if parent.session == session))
                .filter(|child| !child.turn.is_empty())
                .count();
            if children > 0 {
                report = format!(
                    "{report}\nev: subagents still running: {children}; each result starts another turn; {resume} shows them"
                );
            }
            return Ok(report);
        };
        client.interrupt_input(session, &running.turn, expected, input)?;
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// How long an unattended turn retries a local server it lost: enough for a
/// restart to finish, short enough that a script learns the server is gone. A
/// remote one may only be out of reach, with the turn finishing behind the cut,
/// so that wait has no bound.
const LOST_SERVER_BOUND: Duration = Duration::from_secs(30);

/// How long a remote submit is sent again: a remote follow waits out any cut,
/// but a submit that keeps failing may be refused for good, as by a proxy
/// that resets large bodies, and must end.
const REMOTE_SUBMIT_BOUND: Duration = Duration::from_secs(120);

/// How long a submit that failed in transit waits before it is sent again.
const SUBMIT_PAUSE: Duration = Duration::from_millis(500);

/// Sends `input` until the server confirms it or has stayed out of reach
/// for `bound`, or `REMOTE_SUBMIT_BOUND` without one. Keep the input and
/// both guards unchanged when a response is lost. A signal ends the
/// wait between attempts so `stop_turn` can run. The follow loop resumes
/// from its cursor if the server drops the stream in the meantime.
fn submit_until(
    client: &Client,
    session: &str,
    input: &Input,
    expected: &str,
    plan_lineage: Option<&str>,
    bound: Option<Duration>,
    resume: &str,
) -> Result<()> {
    let options = ev_client::SubmitOptions {
        expected_incarnation: Some(expected),
        plan_lineage,
        expected_planning: plan_lineage.map(|_| true),
        take_control: false,
    };
    let bound = bound.unwrap_or(REMOTE_SUBMIT_BOUND);
    let mut lost = None;
    let mut uncertain = false;
    loop {
        let Err(failure) = client.submit(session, input, options) else {
            return Ok(());
        };
        uncertain |= failure.uncertain;
        // Another payload owns a conflicting ID. Its status cannot prove acceptance.
        if uncertain
            && failure.error.reason() != Some("input_id_conflict")
            && let Ok(status) = client.input_status(session, &input.id)
        {
            if status.incarnation.as_deref() != Some(expected)
                || plan_lineage.is_some_and(|lineage| status.lineage != lineage)
            {
                return Err(with_outcome(
                    Error::Message(
                        "input status belongs to another session incarnation or lineage".into(),
                    ),
                    true,
                    resume,
                ));
            }
            return match status.state {
                command::InputState::Queued | command::InputState::Delivered { .. } => Ok(()),
                command::InputState::Consumed { .. } => Err(consumed_input(None)),
                command::InputState::Discarded { .. } => Err(discarded_input()),
            };
        }
        let finish = |error| {
            if uncertain {
                with_outcome(error, true, resume)
            } else {
                error
            }
        };
        let error = failure.error;
        if !error.transient() || STOPPING.load(Ordering::Acquire) {
            return Err(finish(error.into()));
        }
        server_lost(&mut lost, &error.to_string(), Some(bound), resume).map_err(finish)?;
        std::thread::sleep(SUBMIT_PAUSE);
        if STOPPING.load(Ordering::Acquire) {
            return Err(finish(error.into()));
        }
    }
}

fn retired_input(state: &ev_protocol::State, input: &str) -> Error {
    // shell and compaction handoffs use a discard record. the fold
    // checks the original input as well as the reason for removing it.
    match state.input_status(input) {
        Some((_, command::InputState::Consumed { .. })) => consumed_input(state.turn.as_deref()),
        _ => discarded_input(),
    }
}

fn consumed_input(turn: Option<&str>) -> Error {
    let message = match turn {
        Some(id) => format!(
            "a separate turn consumed this input. Wait with --turn {}",
            ev_remote::ssh::shell_quote(&single_line(id))
        ),
        None => "a separate turn consumed this input".into(),
    };
    Error::Turn("consumed".into(), message)
}

fn discarded_input() -> Error {
    Error::Turn("discarded".into(), "the input did not run".into())
}

#[derive(Clone, Copy)]
struct TurnSubmission<'a> {
    input: &'a Input,
    plan: bool,
    detach: bool,
    guard: &'a Once,
    expected: &'a str,
}

/// Submits the input once the history is read, and returns once the turn and
/// its delegations are done, or `bound`, if any, after losing the server.
/// With `plan`, the session enters Plan mode just before the input.
fn follow_turn(
    client: &Client,
    session: &str,
    submission: TurnSubmission<'_>,
    resume: &str,
    bound: Option<Duration>,
    mut observe: impl FnMut(&ev_protocol::Event) -> Result<()>,
) -> Result<()> {
    let input = submission.input;
    claim(client, session, submission.expected)?;
    let mut submitted = false;
    let mut delivered = false;
    let mut lost = None;
    let mut outage = false;
    let mut state = ev_protocol::State::default();
    let mut history = crate::turn::History::default();
    let mut last_retry = None;
    // whether the wait is over, as what ends it may be a failure.
    let mut step = |signal| -> Result<bool> {
        if matches!(signal, Signal::Reset) && history.restart(state.last_seq) {
            state = ev_protocol::State::default();
            return Ok(false);
        }
        let Some(event) = follow_signal(signal, &mut lost, &mut outage, submitted, bound, resume)?
        else {
            return Ok(false);
        };
        // applying a user message removes its input from the queue. A steer
        // delivered into the active turn does not replace the ask's input.
        let steering = event.kind == TYPE_MESSAGE
            && state.turn.is_some()
            && state.queue().iter().any(|queued| {
                queued.mode == ev_protocol::STEER && queued.id == delivered_input(&event)
            });
        if event.persisted() {
            state.apply(&event).map_err(|error| {
                Error::Turn(
                    "unreadable".into(),
                    format!(
                        "cannot fold session history: {error}; {}",
                        outcome_context(submitted, resume)
                    ),
                )
            })?;
        }
        // Earlier turns inform admission but can never be this prompt's answer.
        if !submitted {
            if event.kind == TYPE_LIVE {
                submission.start(client, session, &state, bound, resume)?;
                history.submitted(submission.expected, state.last_seq);
                submitted = true;
                if submission.detach {
                    return Ok(true);
                }
            }
            return Ok(false);
        }
        if history
            .replaying(&event, &state, &input.id)
            .map_err(|message| {
                with_outcome(Error::Turn("reset".into(), message.into()), true, resume)
            })?
        {
            return Ok(false);
        }
        let owned = delivered;
        if !steering {
            mark_delivered(&event, &input.id, &mut delivered, resume)?;
        }
        match event.kind.as_str() {
            ev_protocol::TYPE_CHILD_ACTIVITY => {
                if let Some(activity) = &event.child_activity {
                    say!("{}", crate::terminal::child_activity(activity));
                }
            }
            TYPE_LIVE if owned => crate::turn::report_retry(&event, &mut last_retry),
            TYPE_MESSAGE | TYPE_CODEMODE_CALL | TYPE_STATUS if owned => observe(&event)?,
            TYPE_QUESTION if owned => {
                unattended_question(client, session, event.question.as_deref(), resume)?;
            }
            TYPE_DISCARD
                if event
                    .discard
                    .as_ref()
                    .is_some_and(|discard| discard.input == input.id) =>
            {
                return Err(retired_input(&state, &input.id));
            }
            TYPE_TURN_END if owned => {
                observe(&event)?;
                return match event.turn_end.as_ref().filter(|end| end.status != "done") {
                    Some(end) => Err(unfinished(end, outage, resume)),
                    None => Ok(!state.can_stop()),
                };
            }
            _ => {}
        }
        Ok(false)
    };
    let mut ended = None;
    let followed = client.follow(session, 0, |signal| match step(signal) {
        Ok(false) => ControlFlow::Continue(()),
        end => {
            ended = Some(end.map(drop));
            ControlFlow::Break(())
        }
    });
    follow_result(followed, ended, submitted, resume)
}

impl TurnSubmission<'_> {
    fn start(
        self,
        client: &Client,
        session: &str,
        state: &ev_protocol::State,
        bound: Option<Duration>,
        resume: &str,
    ) -> Result<()> {
        let not_sent = |error| with_outcome(error, false, resume);
        if state.session.incarnation.as_deref() != Some(self.expected) {
            return Err(not_sent(Error::Turn(
                "reset".into(),
                "the session incarnation changed".into(),
            )));
        }
        if state.seen(&self.input.id) {
            return Err(not_sent(Error::Message(
                "this input ID is already recorded".into(),
            )));
        }
        // Work that got in before the claim is visible only after replay.
        if occupied(state) {
            let why = format!(
                "other work reached the session first; ev ask --id needs it idle; {resume} shows it"
            );
            return Err(Error::Turn("busy".into(), why));
        }
        let mut sent = Ok(());
        self.guard.call_once(|| {
            sent = plan_and_submit(
                client,
                session,
                self.input,
                self.plan,
                self.expected,
                bound,
                resume,
            );
        });
        sent
    }
}

fn follow_result(
    followed: std::result::Result<(), ev_client::Error>,
    ended: Option<Result<()>>,
    submitted: bool,
    resume: &str,
) -> Result<()> {
    followed.map_err(|error| {
        Error::Turn(
            "failed".into(),
            format!(
                "cannot follow session: {error}; {}",
                outcome_context(submitted, resume)
            ),
        )
    })?;
    ended.unwrap_or_else(|| {
        Err(with_outcome(
            Error::Turn(
                "closed".into(),
                "session closed before the input completed".into(),
            ),
            submitted,
            resume,
        ))
    })
}

fn follow_signal(
    signal: Signal,
    lost: &mut Option<Instant>,
    outage: &mut bool,
    submitted: bool,
    bound: Option<Duration>,
    resume: &str,
) -> Result<Option<Box<ev_protocol::Event>>> {
    match signal {
        Signal::Connected | Signal::Lineage(_) => {}
        Signal::Lost(reason) => {
            *outage = true;
            server_lost(lost, &reason, bound, resume)
                .map_err(|error| with_outcome(error, submitted, resume))?;
        }
        // a rewound log could replay another input as this one's events.
        Signal::Reset => {
            return Err(Error::Turn(
                "reset".into(),
                format!(
                    "the session's history was reset; {}",
                    outcome_context(submitted, resume)
                ),
            ));
        }
        Signal::Unreadable(seq, why) => {
            return Err(Error::Turn(
                "unreadable".into(),
                format!(
                    "cannot read event {seq}: {why}; {}",
                    outcome_context(submitted, resume)
                ),
            ));
        }
        Signal::Event(event) => {
            if event.persisted() && lost.take().is_some() {
                say!("ev: reconnected");
            }
            return Ok(Some(event));
        }
        Signal::KeepAlive => {
            if lost.take().is_some() {
                say!("ev: reconnected");
            }
        }
    }
    Ok(None)
}

fn outcome_context(submitted: bool, resume: &str) -> String {
    if submitted {
        format!(
            "the prompt's outcome is unknown; inspect the session with {resume} before retrying"
        )
    } else {
        format!("the prompt was not sent; inspect the session with {resume}")
    }
}

fn with_outcome(error: Error, submitted: bool, resume: &str) -> Error {
    let context = outcome_context(submitted, resume);
    match error {
        Error::Turn(status, message) => Error::Turn(status, format!("{message}; {context}")),
        error => Error::Turn("failed".into(), format!("{error}; {context}")),
    }
}

fn mark_delivered(
    event: &ev_protocol::Event,
    input: &str,
    delivered: &mut bool,
    resume: &str,
) -> Result<()> {
    match delivered_input(event) {
        "" => {}
        id if id == input => {
            *delivered = true;
            let _ = DELIVERED_INPUT.set(input.to_owned());
        }
        // its turn and answer are not for this script's stdout.
        _ if *delivered => {
            let why = format!("another input reached the session; {resume} shows it");
            return Err(Error::Turn("superseded".into(), why));
        }
        _ => {}
    }
    Ok(())
}

/// Enters Plan mode, with `plan`, and then submits `input`. Plan mode is
/// durable, so the caller waits for the replay to show the session idle; a
/// refusal or a lost answer sends no input, and nothing undoes a switch
/// that may have landed.
fn plan_and_submit(
    client: &Client,
    session: &str,
    input: &Input,
    plan: bool,
    expected: &str,
    bound: Option<Duration>,
    resume: &str,
) -> Result<()> {
    let lineage = if plan {
        let planning = SessionCommand::Planning(command::Planning {
            expected_incarnation: Some(expected.to_owned()),
            enabled: true,
        });
        let accepted = client.command(session, &planning).map_err(|error| {
            Error::Message(format!(
                "cannot enter Plan mode: {error}; the prompt was not sent"
            ))
        })?;
        Some(
            accepted
                .lineage
                .filter(|value| !value.trim().is_empty())
                .ok_or_else(|| {
                    Error::Message(
                        "Plan mode response has no lineage; the prompt was not sent".into(),
                    )
                })?,
        )
    } else {
        None
    };
    submit_until(
        client,
        session,
        input,
        expected,
        lineage.as_deref(),
        bound,
        resume,
    )
}

/// The failure of a turn that ended, but not done.
fn unfinished(end: &ev_protocol::TurnEnd, outage: bool, resume: &str) -> Error {
    let mut outcome = terminal::turn_outcome(end);
    // the person cannot tell what became of the session otherwise.
    if outage {
        outcome = format!("{outcome}; {resume} continues the session");
    }
    Error::Turn(end.status.clone(), outcome)
}

/// Says the first loss of the server, and fails once it has been gone for `bound`.
fn server_lost(
    since: &mut Option<Instant>,
    reason: &str,
    bound: Option<Duration>,
    resume: &str,
) -> Result<()> {
    let since = *since.get_or_insert_with(|| {
        let limit = bound.map_or(String::new(), |bound| {
            format!(" for up to {}s", bound.as_secs())
        });
        say!("ev: lost the server: {reason}; retrying{limit}");
        Instant::now()
    });
    match bound {
        Some(bound) if since.elapsed() >= bound => Err(Error::Turn(
            "lost".into(),
            format!(
                "the server stayed unreachable for {}s: {reason}; {resume} reconnects to the session",
                bound.as_secs()
            ),
        )),
        _ => Ok(()),
    }
}

/// Whether work is ahead of an input submitted now.
fn occupied(state: &ev_protocol::State) -> bool {
    state.turn.is_some() || state.question.is_some() || !state.queue().is_empty()
}

/// The input `event` delivers, empty if none. The replay holds a continued
/// session's earlier turns, so only what follows an input's delivery is its own.
fn delivered_input(event: &ev_protocol::Event) -> &str {
    match &event.message {
        Some(message) if event.kind == TYPE_MESSAGE && message.role == "user" => &message.input,
        _ => "",
    }
}

const MAX_STDIN_BYTES: usize = 2 << 20;

/// Validate the text before creating a session or taking control of one.
fn session_prompt(args: &Args) -> Result<String> {
    let prompt = if args.flag("stdin") {
        let input = std::io::stdin();
        if input.is_terminal() {
            return Err(Error::Usage(
                "--stdin needs a pipe or a redirected file".into(),
            ));
        }
        let words = args.words.join(" ");
        let instruction = words.trim();
        let message = trimmed_prompt(session_stdin(input, instruction)?);
        if message.len() <= instruction.len() {
            return Err(Error::Usage(
                "--stdin needs nonempty text from a pipe or file".into(),
            ));
        }
        message
    } else {
        words_or_stdin(args, |input| session_stdin(input, ""))?
    };
    check_prompt_length(prompt.len())?;
    Ok(prompt)
}

fn check_prompt_length(bytes: usize) -> Result<()> {
    if bytes > ev_protocol::MAX_INPUT_TEXT {
        return Err(Error::Usage(format!(
            "prompt exceeds the 1 MiB session limit (at least {bytes} bytes)"
        )));
    }
    Ok(())
}

fn trimmed_prompt(mut text: String) -> String {
    text.truncate(text.trim_end().len());
    let leading = text.len() - text.trim_start().len();
    text.drain(..leading);
    // a heavily padded pipe should release its unused storage before the turn.
    if text.len() < text.capacity() / 2 {
        text.shrink_to_fit();
    }
    text
}

/// The prompt in the arguments, or else on stdin when it is no terminal.
fn words_or_stdin(
    args: &Args,
    read: impl FnOnce(std::io::Stdin) -> Result<String>,
) -> Result<String> {
    let prompt = trimmed_prompt(args.words.join(" "));
    if prompt.is_empty() && !std::io::stdin().is_terminal() {
        return read(std::io::stdin()).map(trimmed_prompt);
    }
    Ok(prompt)
}

/// A session message may fit after trimming boundary whitespace. Once another
/// non-whitespace character makes it too long, the producer need not close.
fn session_stdin(mut input: impl Read, instruction: &str) -> Result<String> {
    let prefix = if instruction.is_empty() {
        0
    } else {
        instruction.len() + 2
    };
    // an instruction and its blank line need at least one byte of context.
    if prefix >= ev_protocol::MAX_INPUT_TEXT {
        return Err(Error::Usage(
            "instruction leaves no room for stdin within the 1 MiB limit".into(),
        ));
    }
    let mut bytes = instruction.as_bytes().to_vec();
    if prefix > 0 {
        bytes.extend_from_slice(b"\n\n");
    }
    let mut checked = prefix;
    let mut first = None;
    let mut chunk = [0; 8192];
    loop {
        let limit = if bytes.len() <= ev_protocol::MAX_INPUT_TEXT {
            ev_protocol::MAX_INPUT_TEXT
        } else {
            prefix + MAX_STDIN_BYTES
        };
        let count = chunk.len().min(limit + 1 - bytes.len());
        let read = match input.read(&mut chunk[..count]) {
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
            result => result?,
        };
        if read == 0 {
            return decode_prompt(bytes);
        }
        if bytes.len() + read - prefix > MAX_STDIN_BYTES {
            return Err(Error::Usage("prompt exceeds 2 MiB".into()));
        }
        bytes.extend_from_slice(&chunk[..read]);
        if bytes.len() < ev_protocol::MAX_INPUT_TEXT
            || prefix == 0 && bytes.len() == ev_protocol::MAX_INPUT_TEXT
        {
            continue;
        }
        let upcoming = &bytes[checked..];
        let valid = match std::str::from_utf8(upcoming) {
            Ok(text) => text,
            Err(err) if err.error_len().is_none() => {
                // the next read can complete a character at this boundary.
                std::str::from_utf8(&upcoming[..err.valid_up_to()]).expect("valid prefix")
            }
            Err(_) => return Err(Error::Usage("prompt is not valid UTF-8".into())),
        };
        let significant = valid.trim_end();
        if !significant.is_empty() {
            let start = first.get_or_insert_with(|| {
                checked + significant.len() - significant.trim_start().len()
            });
            let leading = if prefix == 0 { *start } else { 0 };
            check_prompt_length(checked + significant.len() - leading)?;
        } else if prefix > 0 && first.is_none() {
            // all input so far would be internal indentation. any nonblank
            // payload would now exceed the limit, even with the pipe still open.
            return Err(Error::Usage(
                "instruction and indentation leave no room for stdin within the 1 MiB limit".into(),
            ));
        }
        checked += valid.len();
    }
}

fn decode_prompt(bytes: Vec<u8>) -> Result<String> {
    String::from_utf8(bytes).map_err(|_| Error::Usage("prompt is not valid UTF-8".into()))
}

/// The limit comes before decoding: a cut inside a character would
/// otherwise report invalid UTF-8 instead of the size.
fn prompt_from(input: impl Read) -> Result<String> {
    let mut prompt = Vec::new();
    input
        .take((MAX_STDIN_BYTES + 1) as u64)
        .read_to_end(&mut prompt)?;
    if prompt.len() > MAX_STDIN_BYTES {
        return Err(Error::Usage("prompt exceeds 2 MiB".into()));
    }
    decode_prompt(prompt)
}

/// The default invocation is convenient at a terminal. In a script,
/// several unmarked arguments are indistinguishable from an unknown
/// command and must not start a session or a paid turn.
fn check_implicit_prompt(args: &Args, terminal: bool) -> Result<()> {
    // At a terminal, keep the existing separator behavior. In scripts,
    // only a separator before any prompt word is explicit intent.
    let escaped = if terminal {
        args.literal_from().is_some()
    } else {
        args.literal_from() == Some(0)
    };
    if args.literal_from() != Some(0)
        && let Some(command) = args.words.first()
    {
        retired_command(command)?;
    }
    if !escaped && let Some(refusal) = misspelled(&args.words) {
        return Err(Error::Usage(refusal));
    }
    if !terminal && !escaped && args.words.len() > 1 {
        return Err(Error::Usage(format!(
            "unknown command {:?}; use ev ask \"...\" or ev -- ... for a multi-word prompt",
            args.words[0]
        )));
    }
    Ok(())
}

/// Why words that begin with a command, or nearly, are no prompt. An exact
/// command gets here only behind a flag: run reads the first argument.
fn misspelled(words: &[String]) -> Option<String> {
    let command = match words {
        [word] => near_command(word),
        // the usual form of the commands that take a session.
        [word, id]
            if matches!(id.as_str(), "last" | ASSISTANT)
                || id.bytes().all(|byte| byte.is_ascii_hexdigit()) =>
        {
            near_command(word).filter(|command| matches!(*command, "close" | "resume" | "show"))
        }
        _ => None,
    }?;
    let prompt = words.join(" ");
    Some(if words[0] == command {
        format!(
            "flags go after the command: ev {prompt} [flags]; ev -- {prompt} sends it as a prompt"
        )
    } else {
        format!(
            "{:?} is not a command; did you mean ev {command}? ev -- {prompt} sends it as a prompt",
            words[0]
        )
    })
}

/// The command a word is, or is likely a typo of: behind the same first
/// letter, its letters in another order, or one missing from a long command.
fn near_command(word: &str) -> Option<&'static str> {
    // what other tools call these.
    let known = match word {
        "ls" | "list" | "ps" => Some("sessions"),
        "archive" | "delete" | "kill" | "rm" => Some("close"),
        "attach" => Some("resume"),
        "cat" | "logs" => Some("show"),
        "models" => Some("help flags"),
        _ => None,
    };
    if known.is_some() {
        return known;
    }
    let sorted = |text: &str| {
        let mut letters = text.as_bytes().to_vec();
        letters.sort_unstable();
        letters
    };
    COMMANDS.iter().copied().find(|command| {
        let dropped = || {
            command.len() >= 6
                && (1..command.len())
                    .any(|at| word.strip_prefix(&command[..at]) == Some(&command[at + 1..]))
        };
        word.as_bytes().first() == command.as_bytes().first()
            && (sorted(word) == sorted(command) || dropped())
    })
}

fn terminal_available() -> bool {
    std::io::stdin().is_terminal()
        && std::io::stdout().is_terminal()
        && std::env::var("TERM").is_ok_and(|term| term != "dumb")
}

#[cfg(test)]
mod prompt_tests {
    use super::*;

    struct StillOpen;
    impl Read for StillOpen {
        fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
            panic!("read past a known oversized message");
        }
    }

    #[test]
    fn oversized_prompts_report_their_size_even_mid_character() {
        let large = "é".repeat((1 << 20) + 1);
        let error = prompt_from(large.as_bytes()).unwrap_err();
        assert!(error.to_string().contains("exceeds 2 MiB"), "{error}");
        assert_eq!(prompt_from("ok".as_bytes()).unwrap(), "ok");
        assert!(prompt_from(&b"\xff"[..]).is_err());
    }

    #[test]
    fn a_full_message_can_end_in_whitespace_split_across_reads() {
        let full = "é".repeat(ev_protocol::MAX_INPUT_TEXT / 2);
        let input = "\u{2002}"
            .as_bytes()
            .chain(full.as_bytes())
            .chain(&[0xe3][..])
            .chain(&[0x80, 0x80, b'\n'][..]);
        assert_eq!(session_stdin(input, "").unwrap().trim(), full);
        let invalid = full.as_bytes().chain(&[0xe3][..]);
        assert!(
            session_stdin(invalid, "")
                .unwrap_err()
                .to_string()
                .contains("valid UTF-8")
        );
        assert!(
            session_stdin(std::io::repeat(b' '), "")
                .unwrap_err()
                .to_string()
                .contains("2 MiB")
        );
    }

    #[test]
    fn another_character_makes_trailing_padding_count_without_another_read() {
        let full = "x".repeat(ev_protocol::MAX_INPUT_TEXT);
        let input = full
            .as_bytes()
            .chain(&b"\n"[..])
            .chain(&b"z"[..])
            .chain(StillOpen);
        assert!(
            session_stdin(input, "")
                .unwrap_err()
                .to_string()
                .contains("1 MiB")
        );
    }

    #[test]
    fn piped_context_charges_the_separator_and_leading_indentation() {
        let instruction = "i".repeat(ev_protocol::MAX_INPUT_TEXT - 6);
        let exact = session_stdin("  é".as_bytes(), &instruction).unwrap();
        assert_eq!(exact.len(), ev_protocol::MAX_INPUT_TEXT);
        assert!(exact.ends_with("\n\n  é"));
        let padded = session_stdin(&b"x    "[..], &instruction).unwrap();
        assert!(trimmed_prompt(padded).ends_with("\n\nx"));
        assert!(session_stdin("   é".as_bytes(), &instruction).is_err());
        assert!(session_stdin(&b"x"[..], &"i".repeat(ev_protocol::MAX_INPUT_TEXT - 2)).is_err());
        assert!(session_stdin((&b"    "[..]).chain(StillOpen), &instruction).is_err());
    }

    #[test]
    fn session_prompt_counts_trimmed_utf8_bytes() {
        let at_limit = "é".repeat(ev_protocol::MAX_INPUT_TEXT / 2);
        let mut args = Args::default();
        args.words.push(format!("  {at_limit}\n"));
        assert_eq!(session_prompt(&args).unwrap(), at_limit);
        args.words = vec![format!("{at_limit}x")];
        let error = session_prompt(&args).unwrap_err();
        assert!(error.to_string().contains("1048577 bytes"), "{error}");
    }

    #[test]
    fn an_implicit_prompt_requires_intent_only_without_a_terminal() {
        let words = |input: &[&str]| {
            Args::parse(
                &input
                    .iter()
                    .map(|word| (*word).to_owned())
                    .collect::<Vec<_>>(),
                &[],
                &[],
            )
            .unwrap()
        };
        for input in [
            &["projects", "list"][..],
            &["--model", "--", "projects", "list"],
            &["projects", "list", "--"],
            &["projects", "--", "list"],
            &["ls", "--"],
        ] {
            let args = words(input);
            assert!(check_implicit_prompt(&args, true).is_ok(), "{input:?}");
            assert!(
                matches!(check_implicit_prompt(&args, false), Err(Error::Usage(_))),
                "{input:?}"
            );
        }
        for input in [
            &["projects list"][..],
            &["--", "projects", "list"],
            &["--model", "m", "--", "projects", "list"],
            &["fix"],
            &["--", "ls"],
            &[],
        ] {
            assert!(
                check_implicit_prompt(&words(input), false).is_ok(),
                "{input:?}"
            );
        }
    }

    #[test]
    fn only_likely_typos_are_taken_for_commands() {
        for (word, command) in [
            ("session", "sessions"),
            ("sesions", "sessions"),
            ("volmes", "volumes"),
            ("sessoins", "sessions"),
            ("volume", "volumes"),
            ("clsoe", "close"),
            ("resmue", "resume"),
            ("mpc", "mcp"),
            ("shwo", "show"),
            ("top", "top"),
            ("volumes", "volumes"),
        ] {
            assert_eq!(near_command(word), Some(command), "{word}");
        }
        for word in [
            "fix",
            "hello",
            "hi",
            "go",
            "ok",
            "test",
            "review",
            "code",
            "merge",
            "solve",
            "start",
            "commit",
            "build",
            "continue",
            "clos e",
            "sessionsessions",
            "remove",
            "server",
            "clone",
            "step",
            "pop",
            "map",
            "task",
            "computer",
            "decode",
            "lessons",
            "missions",
            "versions",
            "vim",
            "am",
            "cp",
            "tcp",
            "versión",
            "stöp",
            "post",
            "how",
            "shows",
            "shown",
            "shadow",
        ] {
            assert_eq!(near_command(word), None, "{word}");
        }
    }
}

#[cfg(test)]
mod environment_tests {
    use super::*;

    #[test]
    fn local_open_resolves_aliases_and_rejects_missing_paths() {
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join("file with spaces.txt");
        std::fs::write(&file, "test").unwrap();
        let alias = temp.path().join("alias");
        std::os::unix::fs::symlink(&file, &alias).unwrap();
        let forwarded = local_open_target(alias.to_str().unwrap()).unwrap();
        assert_eq!(&forwarded[..2], ["__local", "file"]);
        assert_eq!(Path::new(&forwarded[2]), file.canonicalize().unwrap());
        assert!(local_open_target(temp.path().join("missing").to_str().unwrap()).is_err());
        assert_eq!(
            local_open_target(temp.path().to_str().unwrap()).unwrap()[1],
            "directory"
        );
    }

    #[test]
    fn return_commands_preserve_the_remote_as_one_shell_argument() {
        let remote = "remote O'Brien test";
        for observe in [false, true] {
            let mut args =
                Args::promptless(&[format!("--observe={observe}")], &[], &["observe"]).unwrap();
            args.set_remote(remote.into());
            for verb in ["resume", "close"] {
                let hint = session_command(verb, &args, "abc");
                let parsed = std::process::Command::new("/bin/sh")
                    .args(["-c", &format!("set -- {hint}\nprintf '%s\\n' \"$@\"")])
                    .output()
                    .unwrap();
                assert!(parsed.status.success(), "{hint:?}");
                let mut expected = vec!["ev", verb, "--remote", remote];
                if observe && verb == "resume" {
                    expected.push("--observe");
                }
                expected.push("abc");
                assert_eq!(
                    String::from_utf8(parsed.stdout)
                        .unwrap()
                        .lines()
                        .collect::<Vec<_>>(),
                    expected
                );
            }
        }
    }

    #[test]
    fn a_resolved_path_replaces_the_one_a_session_would_get() {
        let mut app = App {
            paths: Paths {
                state: "/unused".into(),
                config: "/unused".into(),
                codex: "/unused".into(),
                path: None,
            },
            client_id: "test-client".into(),
        };
        let client = app.paths.client(&app.client_id);
        let paths = |app: &App| -> Vec<String> {
            app.environment(&client)
                .into_iter()
                .filter(|entry| entry.starts_with("PATH="))
                .collect()
        };
        let inherited = format!("PATH={}", std::env::var("PATH").unwrap());
        assert_eq!(paths(&app), [inherited]);
        app.paths.path = Some("/go/bin:/usr/bin".into());
        assert_eq!(paths(&app), ["PATH=/go/bin:/usr/bin"]);
    }
}

#[cfg(test)]
mod turn_tests;

#[cfg(test)]
mod locate_tests;

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;

    fn paths(root: &Path) -> Paths {
        Paths {
            state: root.join("state"),
            config: root.join("ev"),
            codex: root.join("codex"),
            path: Some("/opt/homebrew/bin:/usr/bin".into()),
        }
    }

    #[test]
    fn an_app_bundle_is_the_cli_inside_contents_macos() {
        assert_eq!(
            app_bundle(Path::new("/Applications/ev.app/Contents/MacOS/ev")),
            Some(PathBuf::from("/Applications/ev.app"))
        );
        assert_eq!(app_bundle(Path::new("/usr/local/bin/ev")), None);
        assert_eq!(app_bundle(Path::new("/x/ev.app/Contents/ev")), None);
        assert_eq!(
            app_bundle(Path::new("/x/Elsewhere/Contents/MacOS/ev")),
            None
        );
        assert_eq!(app_bundle(Path::new("/x/ev.gui/Contents/MacOS/ev")), None);
    }

    #[test]
    fn a_monitor_goes_to_launch_services_with_the_viewers_place() {
        let args = [
            "monitor".to_owned(),
            "--root".to_owned(),
            "/src/ev".to_owned(),
            "--repo".to_owned(),
            "example/ev".to_owned(),
            "--number".to_owned(),
            "42".to_owned(),
        ];
        let command = launch_command(
            Path::new("/Applications/ev.app"),
            &paths(Path::new("/scratch")),
            &args,
        );
        assert_eq!(command.get_program(), "/usr/bin/open");
        let got: Vec<String> = command
            .get_args()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        let mut want = vec![
            "-n".to_owned(),
            "-a".to_owned(),
            "/Applications/ev.app".to_owned(),
        ];
        if let Some(home) = std::env::var_os("HOME") {
            want.push("--env".to_owned());
            want.push(format!("HOME={}", home.to_string_lossy()));
        }
        want.extend(
            [
                "--env",
                "EV_STATE=/scratch/state",
                "--env",
                "EV_HOME=/scratch/ev",
                "--env",
                "CODEX_HOME=/scratch/codex",
                "--env",
                "EV_LOGIN_PATH=0",
                "--env",
                "PATH=/opt/homebrew/bin:/usr/bin",
                "--args",
            ]
            .map(str::to_owned),
        );
        want.extend(args.iter().cloned());
        assert_eq!(got, want, "the launch services arguments");
        assert!(
            command.get_envs().next().is_none(),
            "the app's environment travels as --env, not as this command's"
        );
    }
}
