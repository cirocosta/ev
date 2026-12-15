use std::io::{IsTerminal, Read, Write};
use std::ops::ControlFlow;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard, Once, PoisonError};
use std::time::{Duration, Instant};

use ev_client::{Client, Create, Endpoint, SessionInfo, Signal};
use ev_protocol::{
    Answer, Change, Decision, Input, TYPE_APPROVAL, TYPE_CODEMODE_CALL, TYPE_DISCARD, TYPE_LIVE,
    TYPE_MESSAGE, TYPE_QUESTION, TYPE_STATUS, TYPE_TURN_END,
};

use crate::{
    BUILD, Error, Result, args::Args, paths::Paths, selection::single_line, terminal, turn::Outcome,
};

/// The commands a person may mean; `worker` is not one.
const COMMANDS: &[&str] = &[
    "ask",
    "close",
    "compute",
    "decide",
    "dictate",
    "help",
    "machines",
    "mcp",
    "pair",
    "pod",
    "questions",
    "remote",
    "restart",
    "resume",
    "serve",
    "sessions",
    "show",
    "stop",
    "top",
    "version",
    "view",
    "vm",
    "volumes",
];

const DECIDE_HELP: &str = "decide answers a question, not --help";

pub fn run(input: &[String]) -> Result<()> {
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
        Some("worker") => return crate::worker::run(&input[1..]),
        Some("vm") => return crate::vm::run(&input[1..]),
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
        "stop" | "restart" => {
            let booleans: &[&str] = if command == "restart" {
                &["force"]
            } else {
                &[]
            };
            let args = Args::plain(rest, &[], booleans)?;
            let app = App::find()?;
            no_words(&args)?;
            let client = app.paths.client(&app.client_id);
            if command == "restart" {
                app.paths.restart(&client, args.flag("force"))?;
            } else {
                app.paths.stop(&client)?;
            }
            Ok(())
        }
        "remote" => App::remote(rest),
        "pair" => crate::pair::run(rest),
        "view" => App::view(rest),
        crate::view::APP_SERVER => App::app_server(rest),
        crate::login_path::REFRESH => Ok(crate::login_path::refresh(
            &Paths::find()?.state,
            rest == ["--notify-ready"],
        )?),
        "dictate" => crate::dictate::run(rest),
        "ask" => App::ask(rest),
        // its exit status 1 means no, so failures take another, and only
        // a yes exits 0, help included.
        "decide" => App::judge(rest).map_err(|error| match error {
            Error::Help => Error::Usage(DECIDE_HELP.into()),
            Error::Usage(_) | Error::Child(_) | Error::Failed(_) => error,
            error => Error::Failed(error.to_string()),
        }),
        "sessions" => App::sessions(rest),
        "questions" => App::questions(rest),
        "show" => App::show(rest),
        "volumes" => App::volumes(rest),
        "machines" => App::machines(rest),
        "compute" => App::compute(rest),
        "top" => App::top(rest),
        "mcp" => App::mcp(rest),
        "close" => App::close(rest),
        "pod" => App::pod(rest),
        "resume" => App::interactive(command, rest),
        _ => App::interactive("", input),
    }
}

#[derive(Clone)]
pub struct App {
    pub paths: Paths,
    pub client_id: String,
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
    let allowed = [
        "idle",
        "running",
        "approval",
        "question",
        "closed",
        "provisioning",
    ];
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

    fn write(
        &self,
        out: &mut impl Write,
        layout: Option<&terminal::SessionRows>,
    ) -> std::io::Result<()> {
        let session = &self.session;
        // a pod session runs on its machine's cluster context.
        let machine = session.pod.as_ref().map_or_else(
            || single_line(self.machine),
            |pod| single_line(&format!("{}/{}", self.machine, pod.context)),
        );
        if let Some(layout) = layout {
            return writeln!(out, "{}", layout.render(session, &machine));
        }
        writeln!(
            out,
            "{}\t{machine}\t{}\t{}\t{}\t{}\t{}\t{}",
            session.id,
            session
                .parent
                .as_ref()
                .map_or("-", |parent| parent.session.as_str()),
            single_line(&session.status),
            crate::time::session(&session.updated),
            single_line(&session.cwd),
            single_line(session.display_title()),
            single_line(&session.permissions)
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
            .block_on(ev_server::run(config))
            .map_err(|error| Error::Message(error.to_string()))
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
        if let Some(directory) = remote.strip_prefix("vm:") {
            if directory.is_empty() {
                return Err(Error::Usage("vm: requires a state directory".into()));
            }
            let client = crate::vm::client(Path::new(directory), &self.client_id)?;
            check(&client)?;
            return Ok(client);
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
        self.locate_with(args, reference, LocalServer::UpgradeIdle)
    }

    pub(super) fn locate_reusing_server(&self, args: &Args, reference: &str) -> Result<Located> {
        self.locate_with(args, reference, LocalServer::StartIfMissing)
    }

    fn locate_with(&self, args: &Args, reference: &str, mode: LocalServer) -> Result<Located> {
        // an unset "$ID" in a script must not reach the newest session.
        if reference.is_empty() {
            return Err(Error::Usage(
                "session ID is empty; give an ID, a unique prefix, or last".into(),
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
                Ok(session) if session.id == reference => {
                    return Ok((client, session, remote.to_owned()));
                }
                Ok(_) => {
                    return Err(Error::Message(format!(
                        "the server returned a different session for {reference:?}"
                    )));
                }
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
        if args.has("input") || args.pod() {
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
            permissions: args.get("permissions").to_owned(),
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
                serde_json::to_string_pretty(&client.question_operation(&request)?)
            }
            _ => return Err(Error::Usage("questions list needs a session ID; show needs session and question IDs; mutations use --target".into())),
        }.map_err(|error| Error::Message(error.to_string()))?;
        writeln!(std::io::stdout(), "{output}")?;
        Ok(())
    }

    fn ask(input: &[String]) -> Result<()> {
        let args = Args::parse(input, &[], &["json", "stdin", "plan"])?;
        let app = Self::find()?;
        if args.continues() {
            keeps_permissions(&args)?;
            if args.has("cwd") {
                return Err(Error::Usage(
                    "--id continues a session in its own directory; it excludes --cwd".into(),
                ));
            }
        }
        let prompt = session_prompt(&args)?;
        if prompt.is_empty() {
            return Err(Error::Usage("ask requires a prompt".into()));
        }
        let (client, session) = if args.continues() {
            let (client, session, _) = app.locate(&args, args.get("id"))?;
            (client, session)
        } else {
            let client = app.connect(args.get("remote"))?;
            let session = app.create(&client, &args)?;
            (client, session)
        };
        if !args.flag("json") {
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

    /// Runs `prompt` in the session `ev ask` made or found.
    fn ask_session(
        &self,
        client: &Client,
        args: &Args,
        session: &SessionInfo,
        prompt: &str,
    ) -> Result<()> {
        // queued behind a turn, this input would take the control that
        // turn's own approval needs, and both would wait for good. the
        // claim refuses a closed session, which no resume brings back.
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
        if args.flag("json") {
            watch_signals(client, args, &session.id);
        }
        if args.continues() {
            configure(client, &session.id, args)?;
        }
        say!("ev: session {}", session.id);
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
        say!("ev: session {}", session.id);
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
            &["top-level", "plain"],
        )?;
        let last_count = args.last_count()?;
        let app = Self::find()?;
        no_words(&args)?;
        let search = args.get("search").trim();
        let matches = crate::selection::search_phrase(search);
        let statuses = session_statuses(&args)?;
        let client = app.connect_for_read(args.get("remote"))?;
        let servers = if args.get("remote").is_empty() {
            ev_client::discover(&client)?
        } else {
            vec![ev_client::Server {
                machine: args.get("remote").into(),
                client: client.clone(),
                local: app.local_client(&client),
                host: None,
                build: String::new(),
            }]
        };
        let mut out = std::io::stdout().lock();
        let layout = (out.is_terminal() && !args.flag("plain"))
            .then(|| terminal::SessionRows::for_stdout(&out, search));
        if layout.is_none() {
            writeln!(
                out,
                "ID\tMACHINE\tPARENT\tSTATUS\tUPDATED\tDIRECTORY\tTITLE\tPERMISSIONS"
            )?;
        }
        let mut recent = Vec::new();
        let mut empty = true;
        let status_hint = args.get("status").to_owned();
        let top_level = args.flag("top-level");
        let owner_limit = last_count.filter(|_| search.is_empty());
        let list = move |client: &ev_client::Client| {
            client.list_with_recent_hint(&status_hint, top_level, owner_limit)
        };
        crate::selection::visit_lists(&servers, list, |server, sessions| {
            let mut sessions = match sessions {
                Ok(sessions) => sessions,
                Err(error) if !server.local => {
                    say!("ev: {}: {}", server.machine, Error::Client(error));
                    return Ok(());
                }
                Err(error) => return Err(error.into()),
            };
            if last_count.is_none() {
                sessions.sort_by_key(|session| std::cmp::Reverse(session.updated));
            }
            for session in sessions {
                if !statuses.is_empty() && !statuses.contains(&session.status.as_str())
                    || top_level && session.parent.is_some()
                    || !search.is_empty()
                        && !matches(&single_line(session.display_title()))
                        && !matches(&single_line(&session.cwd))
                {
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
                } else {
                    row.write(&mut out, layout.as_ref())?;
                }
            }
            Ok::<_, Error>(())
        })?;
        if let Some(limit) = last_count {
            recent.sort_unstable_by(ListedSession::newest_first);
            for row in recent.into_iter().take(limit) {
                row.write(&mut out, layout.as_ref())?;
            }
        }
        if layout.is_some() && empty {
            if !search.is_empty() || top_level || !statuses.is_empty() {
                writeln!(out, "No matching sessions.")?;
            } else {
                writeln!(out, "No sessions listed.")?;
            }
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

    /// A shell in a pod session's pod, through the local kubectl.
    fn pod(input: &[String]) -> Result<()> {
        let args = crate::pod::arguments(input)?;
        let app = Self::find()?;
        let (_, session, machine) = app.locate(&args, &args.words[0])?;
        crate::pod::open(&session, !machine.is_empty())
    }

    /// Removes a closed session and its volume for good, which `ev close`
    /// keeps. A destructive verb names its session: a full ID or a unique
    /// prefix, never `last`, and says which machine it reached.
    fn delete_session(input: &[String]) -> Result<()> {
        let args = Args::plain(input, &["remote"], &["yes"])?;
        let app = Self::find()?;
        let [reference] = args.words.as_slice() else {
            return Err(Error::Usage(
                "sessions delete requires one session ID or unique prefix".into(),
            ));
        };
        if reference == "last" {
            return Err(Error::Usage(
                "sessions delete takes a session ID or unique prefix, not last".into(),
            ));
        }
        let (client, session, machine) = app.locate(&args, reference)?;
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
        let args = Args::plain(
            input,
            &["remote", "cwd"],
            &["keep-workspace", "discard-workspace"],
        )?;
        let app = Self::find()?;
        if args.words.len() != 1 || args.flag("keep-workspace") && args.flag("discard-workspace") {
            return Err(Error::Usage(
                "close requires one session ID and at most one of --keep-workspace or --discard-workspace"
                    .into(),
            ));
        }
        let (client, session, machine) = app.locate(&args, &args.words[0])?;
        client.claim(&session.id)?;
        client.close(
            &session.id,
            &ev_client::Close {
                keep_workspace: args.flag("keep-workspace"),
                force: args.flag("discard-workspace"),
                review: None,
            },
        )?;
        // last and a prefix do not say which session this was.
        say!("ev: closed {}", session.id);
        if let Some(volume) = &session.volume
            && !machine.is_empty()
            && !app.local_client(&client)
        {
            // a path on another machine means nothing here.
            say!(
                "ev: the session's files are in volume {} on {machine}; to bring them here: ev volumes pull {machine} {}",
                volume.handle,
                volume.handle
            );
        } else if let Some(volume) = &session.volume {
            // the volume outlives the session; say where its work is.
            let discarded = if session.pod.is_some() && args.flag("discard-workspace") {
                "the pod's changes were discarded; "
            } else {
                ""
            };
            say!(
                "ev: {discarded}the session's files are in volume {} at {}",
                volume.handle,
                session.cwd
            );
            // a copied checkout's commits go back the way Git moves commits.
            for input in &volume.inputs {
                let mut copy = PathBuf::from(&session.cwd);
                if input.name != "." {
                    copy.push(&input.name);
                }
                if !input.directory.is_empty() && copy.join(".git").is_dir() {
                    say!(
                        "ev: to take its commits: git -C {} fetch {} HEAD",
                        ev_remote::ssh::shell_quote(&input.directory),
                        ev_remote::ssh::shell_quote(&copy.display().to_string())
                    );
                }
            }
        }
        Ok(())
    }

    fn interactive(command: &str, input: &[String]) -> Result<()> {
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
        let app = Self::find()?;
        let (client, session, prompt) = if command == "resume" {
            if ["input", "id", "pod", "on", "image"]
                .iter()
                .any(|flag| args.has(flag))
            {
                return Err(Error::Usage(
                    "--input, --pod, --on, --image and --id are unsupported for ev resume".into(),
                ));
            }
            keeps_permissions(&args)?;
            if !terminal_available() {
                return Err(Error::Message("resume needs a terminal".into()));
            }
            if args.words.len() > 1 {
                return Err(Error::Usage("resume accepts at most one session ID".into()));
            }
            let reference = args.words.first().map_or("last", String::as_str);
            let (client, mut session, machine) = app.locate(&args, reference)?;
            if configure(&client, &session.id, &args)? {
                session = client.session(&session.id)?;
            }
            args.set_remote(machine);
            (client, session, String::new())
        } else {
            args.check_retry()?;
            // a misspelled command must not start a paid turn; ev ask and
            // -- say the word is meant.
            if !input.iter().any(|word| word == "--")
                && let Some(refusal) = misspelled(&args.words)
            {
                return Err(Error::Usage(refusal));
            }
            let prompt = session_prompt(&args)?;
            if !terminal_available() && prompt.is_empty() {
                return Err(Error::Message(
                    "the interactive client needs a terminal on stdin and stdout and a TERM other than dumb; pass a prompt, or use ev ask in scripts".into(),
                ));
            }
            let client = app.connect(args.get("remote"))?;
            let session = app.create(&client, &args)?;
            (client, session, prompt)
        };
        if !terminal_available() {
            say!("ev: session {}", session.id);
            return run_ask(&app, &client, &args, &session, &prompt);
        }
        terminal::run(&app, client, session, args, prompt)
    }

    fn view(input: &[String]) -> Result<()> {
        let replace = input.first().is_some_and(|word| word == "--exec");
        let input = if replace { &input[1..] } else { input };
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
        crate::pod::exited(command.status().map_err(unstarted)?)
    }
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
    watch_signals(client, args, &session.id);
    let expected = expected_incarnation(client, session.incarnation.as_deref(), &resume)?;
    let bound = app.local_client(client).then_some(LOST_SERVER_BOUND);
    let submission = TurnSubmission {
        input: &input,
        plan,
        guard: &SUBMIT,
        expected,
    };
    let result = follow_turn(client, &session.id, submission, &resume, bound, observe);
    // the signal's watcher owns the exit; this bound outlives only its death.
    if STOPPING.load(Ordering::Acquire) {
        std::thread::sleep(2 * STOP_WAIT);
    }
    result
}

fn expected_incarnation<'a>(
    client: &Client,
    incarnation: Option<&'a str>,
    resume: &str,
) -> Result<Option<&'a str>> {
    let info = client
        .info()
        .map_err(|error| with_outcome(error.into(), false, resume))?;
    if info
        .capabilities
        .iter()
        .any(|cap| cap == ev_protocol::SESSION_INPUTS_CAPABILITY)
    {
        return incarnation
            .filter(|value| !value.trim().is_empty())
            .map(Some)
            .ok_or_else(|| {
                Error::Turn(
                    "failed".into(),
                    format!(
                        "the session has no incarnation; {}",
                        outcome_context(false, resume)
                    ),
                )
            });
    }
    Ok(None)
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
        if !models.providers.is_empty()
            && !models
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
        (&mut settings.permissions, args.get("permissions")),
    ] {
        if !value.is_empty() {
            value.clone_into(field);
        }
    }
    Ok(())
}

/// Applies the session flags on an existing session, returning whether it sent a change.
fn configure(client: &Client, session: &str, args: &Args) -> Result<bool> {
    let change = Change {
        provider: args.get("provider").to_owned(),
        model: args.get("model").to_owned(),
        effort: args.get("effort").to_owned(),
    };
    if change == Change::default() {
        return Ok(false);
    }
    // a claim cannot be undone, and the server refuses a bad provider before
    // it asks who controls the session; so claim only when that is the refusal.
    match client.configure(session, &change) {
        Err(error) if error.code() == Some("not_controller") => {
            client.claim(session)?;
            client.configure(session, &change)?;
        }
        result => result?,
    }
    Ok(true)
}

/// A session's permissions are fixed when it starts; asking an existing
/// one for less must not look as if it worked.
fn keeps_permissions(args: &Args) -> Result<()> {
    if args.has("permissions") {
        return Err(Error::Usage(
            "--permissions applies when a session starts; an existing session keeps its own".into(),
        ));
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

/// Refuses a request of this client's own input. Only those: before its
/// delivery, a request is history or another client's.
fn unattended_response(
    client: &Client,
    session: &str,
    event: &ev_protocol::Event,
) -> std::result::Result<(), ev_client::Error> {
    match event.kind.as_str() {
        TYPE_APPROVAL => match event.approval.as_ref() {
            Some(approval) => {
                client.decide(
                    session,
                    &Decision {
                        approval: approval.id.clone(),
                        reason: "an unattended session cannot ask for approval".into(),
                        ..Decision::default()
                    },
                )?;
                // the tool's name only: its effect is model-written text.
                say!(
                    "ev: refused {}: no one attends this session to approve it",
                    approval.tool
                );
                Ok(())
            }
            None => Ok(()),
        },
        TYPE_QUESTION => match event.question.as_ref() {
            Some(question) => {
                client.answer(
                    session,
                    &Answer {
                        question: question.id.clone(),
                        answers: vec![ev_protocol::Reply::default(); question.questions.len()],
                        ..Answer::default()
                    },
                )?;
                say!("ev: left a question blank: no one attends this session to answer it");
                Ok(())
            }
            None => Ok(()),
        },
        _ => Ok(()),
    }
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

/// Whether the server holds an input it has yet to deliver, as while a pod saves.
static UNDELIVERED: AtomicBool = AtomicBool::new(false);

/// Starts the watcher of the signals that stop this process's one
/// unattended input. Once: `--json` owes its object from the session on,
/// and so starts it before the turn does.
fn watch_signals(client: &Client, args: &Args, session: &str) {
    static WATCHED: Once = Once::new();
    WATCHED.call_once(|| {
        let resume = resume_command(args, session);
        let close = session_command("close", args, session);
        // with no handler the signal's default action still ends ev.
        let _ = stop_on_signal(client.clone(), session.to_owned(), resume, close);
    });
}

/// Stopping `ev ask` means stopping its work: a script's Ctrl-C or a supervisor's
/// SIGTERM should not leave a turn spending tokens unseen. A second signal exits
/// without waiting for the server. This thread never writes to stderr or stdout
/// itself, so neither can keep ev alive when blocked.
fn stop_on_signal(
    client: Client,
    session: String,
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
                let line = stop_turn(&client, &session, &resume, &close).unwrap_or_else(|error| {
                    format!("ev: cannot interrupt the turn: {error}; it may still run; {resume} shows it")
                });
                // the object first: a full stderr must not cost a script it.
                report_signal(&line);
                say!("{line}");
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
async fn received(signal: &mut Option<tokio::signal::unix::Signal>) {
    match signal {
        Some(signal) => drop(signal.recv().await),
        None => std::future::pending().await,
    }
}

/// Whether ev started with `signal` ignored, as `trap ''` leaves it and as a
/// POSIX shell does for a background job: whoever did so wants the job kept.
#[allow(unsafe_code)]
fn ignored(signal: libc::c_int) -> bool {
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
fn die_of(signal: libc::c_int) -> ! {
    // SAFETY: neither call reads or writes memory of this process.
    unsafe {
        libc::signal(signal, libc::SIG_DFL);
        libc::raise(signal);
    }
    std::process::exit(128 + signal)
}

/// Waits out the input's submit and delivery, interrupts until no turn runs,
/// and says what is left. The watcher bounds how long this takes.
fn stop_turn(client: &Client, session: &str, resume: &str, close: &str) -> Result<String> {
    SUBMIT.call_once(|| {});
    while UNDELIVERED.load(Ordering::Acquire) {
        std::thread::sleep(Duration::from_millis(50));
    }
    loop {
        let sessions = client.list()?;
        let listed = sessions.iter().find(|listed| listed.id == session);
        if listed.is_none_or(|listed| listed.turn.is_empty()) {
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
        }
        client.interrupt(session, "")?;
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
/// for `bound`, or `REMOTE_SUBMIT_BOUND` without one. The server accepts an
/// input id once, so a request whose answer was lost is sent again
/// unchanged. A signal ends the wait between attempts, so `stop_turn` is
/// not held behind it. Meanwhile the follow stream is not read; if the
/// server drops it, the follow loop resumes from its cursor.
fn submit_until(
    client: &Client,
    session: &str,
    input: &Input,
    expected: Option<&str>,
    bound: Option<Duration>,
    resume: &str,
) -> Result<()> {
    let bound = bound.unwrap_or(REMOTE_SUBMIT_BOUND);
    let mut lost = None;
    let mut uncertain = false;
    loop {
        let failure = match client.submit_with_outcome(session, input, expected) {
            Ok(_) if uncertain && expected.is_none() => {
                return Err(with_outcome(
                    Error::Message("cannot confirm the original session incarnation".into()),
                    true,
                    resume,
                ));
            }
            Ok(_) => return Ok(()),
            Err(failure) => failure,
        };
        uncertain |= failure.uncertain;
        if uncertain
            && let Some(incarnation) = expected
            && let Ok(status) = client.input_status(session, &input.id)
        {
            if status.incarnation.as_deref() == Some(incarnation) {
                return Ok(());
            }
            return Err(with_outcome(
                Error::Message("input status belongs to another session incarnation".into()),
                true,
                resume,
            ));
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

#[derive(Clone, Copy)]
struct TurnSubmission<'a> {
    input: &'a Input,
    plan: bool,
    guard: &'a Once,
    expected: Option<&'a str>,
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
    let TurnSubmission {
        input,
        plan,
        guard,
        expected,
    } = submission;
    client.claim(session)?;
    let mut submitted = false;
    let mut delivered = false;
    let mut lost = None;
    let mut outage = false;
    let mut state = ev_protocol::State::default();
    let mut history = crate::turn::History::default();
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
        if history
            .replaying(&event, &state, &input.id)
            .map_err(|message| {
                with_outcome(Error::Turn("reset".into(), message.into()), true, resume)
            })?
        {
            return Ok(false);
        }
        let owned = delivered;
        match delivered_input(&event) {
            "" => {}
            id if id == input.id => {
                delivered = true;
                UNDELIVERED.store(false, Ordering::Release);
            }
            // its turn and answer are not for this script's stdout.
            _ if delivered => {
                let why = format!("another input reached the session; {resume} shows it");
                return Err(Error::Turn("superseded".into(), why));
            }
            _ => {}
        }
        match event.kind.as_str() {
            TYPE_LIVE if !submitted => {
                verify_incarnation(&state, expected, resume)?;
                submitted = true;
                // the claim keeps other clients out, so work that got in
                // before it shows here: fail closed, as ask's check would.
                if occupied(&state) {
                    let why = format!(
                        "other work reached the session first; ev ask --id needs it idle; {resume} shows it"
                    );
                    return Err(Error::Turn("busy".into(), why));
                }
                let mut sent = Ok(());
                guard.call_once(|| {
                    sent = plan_and_submit(client, session, input, plan, expected, bound, resume);
                });
                sent?;
                if let Some(incarnation) = expected {
                    history.submitted(incarnation, state.last_seq);
                }
            }
            ev_protocol::TYPE_CHILD_ACTIVITY => {
                if let Some(activity) = &event.child_activity {
                    say!("{}", crate::terminal::child_activity(activity));
                }
            }
            TYPE_MESSAGE | TYPE_CODEMODE_CALL | TYPE_STATUS if owned => observe(&event)?,
            TYPE_APPROVAL | TYPE_QUESTION if owned => unattended_response(client, session, &event)?,
            TYPE_DISCARD
                if event
                    .discard
                    .as_ref()
                    .is_some_and(|discard| discard.input == input.id) =>
            {
                return Err(Error::Turn(
                    "discarded".into(),
                    "the input did not run".into(),
                ));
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

fn verify_incarnation(
    state: &ev_protocol::State,
    expected: Option<&str>,
    resume: &str,
) -> Result<()> {
    if expected.is_some() && state.session.incarnation.as_deref() != expected {
        return Err(Error::Turn(
            "reset".into(),
            format!(
                "the session incarnation changed; {}",
                outcome_context(false, resume)
            ),
        ));
    }
    Ok(())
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
        Signal::Connected => {}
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

/// Enters Plan mode, with `plan`, and then submits `input`. Plan mode is
/// durable, so the caller waits for the replay to show the session idle; a
/// refusal or a lost answer sends no input, and nothing undoes a switch
/// that may have landed.
fn plan_and_submit(
    client: &Client,
    session: &str,
    input: &Input,
    plan: bool,
    expected: Option<&str>,
    bound: Option<Duration>,
    resume: &str,
) -> Result<()> {
    if plan && let Err(error) = client.set_planning(session, true) {
        return Err(Error::Message(format!(
            "cannot enter Plan mode: {error}; the prompt was not sent"
        )));
    }
    UNDELIVERED.store(true, Ordering::Release);
    submit_until(client, session, input, expected, bound, resume)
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
    state.turn.is_some()
        || state.approval.is_some()
        || state.question.is_some()
        || !state.queue().is_empty()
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

/// Why words that begin with a command, or nearly, are no prompt. An exact
/// command gets here only behind a flag: run reads the first argument.
fn misspelled(words: &[String]) -> Option<String> {
    let command = match words {
        [word] => near_command(word),
        // the usual form of the commands that take a session.
        [word, id] if id == "last" || id.bytes().all(|byte| byte.is_ascii_hexdigit()) => {
            near_command(word)
                .filter(|command| matches!(*command, "close" | "resume" | "pod" | "show"))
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
    fn return_commands_preserve_the_remote_as_one_shell_argument() {
        let remote = "vm:/tmp/O'Brien test";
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
mod turn_tests {
    use serde_json::{Value, json};

    use super::*;

    fn event(kind: &str, message: &Value) -> ev_protocol::Event {
        serde_json::from_value(json!({
            "time": "2026-10-31T00:00:00Z", "type": kind, "message": message,
        }))
        .unwrap()
    }

    /// A server giving each connection the next of `responses`, and then
    /// refusing them.
    fn scripted(responses: Vec<String>) -> (Client, std::thread::JoinHandle<()>) {
        let (client, _, server) = recorded(responses);
        (client, server)
    }

    /// `scripted`, which also says what each request asked: a command's
    /// type, or the method and path of anything else.
    fn recorded(
        responses: Vec<String>,
    ) -> (
        Client,
        std::sync::mpsc::Receiver<String>,
        std::thread::JoinHandle<()>,
    ) {
        use std::io::{BufRead, BufReader, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let (asked, requests) = std::sync::mpsc::channel();
        let server = std::thread::spawn(move || {
            for response in responses {
                let (socket, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(socket);
                let mut length = 0;
                let mut head = String::new();
                loop {
                    let mut line = String::new();
                    reader.read_line(&mut line).unwrap();
                    if head.is_empty() {
                        head = line.split(' ').take(2).collect::<Vec<_>>().join(" ");
                    }
                    if let Some(value) = line.to_lowercase().strip_prefix("content-length: ") {
                        length = value.trim().parse().unwrap();
                    }
                    if line == "\r\n" {
                        break;
                    }
                }
                let mut request = vec![0; length];
                reader.read_exact(&mut request).unwrap();
                let kind = serde_json::from_slice::<Value>(&request)
                    .ok()
                    .and_then(|body| {
                        let kind = body["type"].as_str()?;
                        if kind == "input.submit" {
                            Some(format!("{kind} {}", body["expected_incarnation"]))
                        } else {
                            Some(kind.to_owned())
                        }
                    });
                let _ = asked.send(kind.unwrap_or(head));
                reader.get_mut().write_all(response.as_bytes()).unwrap();
            }
        });
        (
            Client::new(Endpoint::Tcp(address.to_string()), "fixture"),
            requests,
            server,
        )
    }

    fn reply(status: &str, body: &str) -> String {
        format!(
            "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
    }

    #[test]
    fn a_lost_submit_is_sent_again_until_its_bound() {
        let input = Input {
            id: "stable".into(),
            text: "hi".into(),
            ..Default::default()
        };
        // a legacy acceptance after a lost response cannot identify the journal.
        let mut cut = vec![String::new(); 4];
        cut.push(reply("200 OK", "{}"));
        let (client, server) = scripted(cut);
        let bound = |ms| Some(Duration::from_millis(ms));
        let error = submit_until(&client, "s", &input, None, bound(10_000), "resume")
            .unwrap_err()
            .to_string();
        assert!(error.contains("outcome is unknown"), "{error}");
        server.join().unwrap();
        // a server that stays away fails once the bound passes.
        let (client, _server) = scripted(vec![String::new(); 64]);
        let error = submit_until(&client, "s", &input, None, bound(200), "resume")
            .unwrap_err()
            .to_string();
        assert!(error.contains("unreachable"), "{error}");
        // a refusal is final at once.
        let (client, server) = scripted(vec![reply("400 Bad Request", r#"{"error":"bad"}"#)]);
        assert!(submit_until(&client, "s", &input, None, bound(10_000), "resume").is_err());
        server.join().unwrap();
    }

    #[test]
    fn server_lost_gives_up_only_with_a_bound() {
        let long_ago = Instant::now().checked_sub(Duration::from_secs(60)).unwrap();
        let bound = Some(Duration::from_secs(30));
        assert!(server_lost(&mut Some(long_ago), "cut", bound, "resume").is_err());
        assert!(server_lost(&mut Some(long_ago), "cut", None, "resume").is_ok());
    }

    #[test]
    fn a_later_refusal_does_not_clear_an_uncertain_submit() {
        let input = Input {
            id: "stable".into(),
            text: "hi".into(),
            ..Default::default()
        };
        let (client, server) = scripted(vec![
            String::new(),
            String::new(),
            String::new(),
            reply(
                "400 Bad Request",
                r#"{"code":"conflict","error":"refused"}"#,
            ),
        ]);
        let error = submit_until(
            &client,
            "s",
            &input,
            None,
            Some(Duration::from_secs(10)),
            "resume",
        )
        .unwrap_err()
        .to_string();
        server.join().unwrap();
        assert!(error.contains("outcome is unknown"), "{error}");
    }

    #[test]
    fn guarded_submit_resolves_lost_acceptance_only_on_original_incarnation() {
        let session = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        let input = Input {
            id: "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb".into(),
            text: "hi".into(),
            ..Default::default()
        };
        for incarnation in ["original", "replacement"] {
            let status = format!(
                r#"{{"id":"{}","seq":1,"lineage":"journal","incarnation":"{incarnation}","status":"queued"}}"#,
                input.id
            );
            let (client, requests, server) = recorded(vec![
                String::new(),
                String::new(),
                String::new(),
                reply("200 OK", &status),
            ]);
            let result = submit_until(
                &client,
                session,
                &input,
                Some("original"),
                Some(Duration::from_secs(10)),
                "resume",
            );
            server.join().unwrap();
            if incarnation == "original" {
                result.unwrap();
            } else {
                let error = result.unwrap_err().to_string();
                assert!(error.contains("outcome is unknown"), "{error}");
            }
            let asked: Vec<_> = requests.try_iter().collect();
            assert_eq!(asked[0], "input.submit \"original\"");
            assert!(
                asked
                    .last()
                    .unwrap()
                    .ends_with(&format!("/inputs/{}", input.id))
            );
        }
    }

    #[test]
    fn legacy_submit_does_not_send_an_incarnation_guard() {
        let input = Input {
            id: "stable".into(),
            text: "hi".into(),
            ..Default::default()
        };
        let (client, requests, server) = recorded(vec![reply("200 OK", "{}")]);
        submit_until(
            &client,
            "s",
            &input,
            None,
            Some(Duration::from_secs(1)),
            "resume",
        )
        .unwrap();
        server.join().unwrap();
        assert_eq!(
            requests.try_iter().collect::<Vec<_>>(),
            ["input.submit null"]
        );
    }

    #[test]
    fn capability_negotiation_selects_guard_or_legacy() {
        for (capabilities, expected) in
            [(r#"["session-inputs-v1"]"#, Some("original")), ("[]", None)]
        {
            let (client, requests, server) = recorded(vec![reply(
                "200 OK",
                &format!(r#"{{"api":9,"capabilities":{capabilities}}}"#),
            )]);
            assert_eq!(
                expected_incarnation(&client, Some("original"), "resume").unwrap(),
                expected
            );
            server.join().unwrap();
            assert_eq!(requests.try_iter().collect::<Vec<_>>(), ["GET /v1/info"]);
        }
        let (client, server) = scripted(vec![reply(
            "200 OK",
            r#"{"api":9,"capabilities":["session-inputs-v1"]}"#,
        )]);
        assert!(
            expected_incarnation(&client, None, "resume")
                .unwrap_err()
                .to_string()
                .contains("not sent")
        );
        server.join().unwrap();
    }

    #[test]
    fn status_lookup_failure_never_clears_uncertainty() {
        let session = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        let input = Input {
            id: "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb".into(),
            text: "hi".into(),
            ..Default::default()
        };
        let missing = reply("404 Not Found", r#"{"code":"not_found","error":"missing"}"#);
        let refused = reply(
            "400 Bad Request",
            r#"{"code":"conflict","error":"refused"}"#,
        );
        let (client, requests, server) = recorded(vec![
            String::new(),
            String::new(),
            String::new(),
            missing.clone(),
            refused,
            missing,
        ]);
        let error = submit_until(
            &client,
            session,
            &input,
            Some("original"),
            Some(Duration::from_secs(10)),
            "resume",
        )
        .unwrap_err()
        .to_string();
        server.join().unwrap();
        assert!(error.contains("outcome is unknown"), "{error}");
        let asked: Vec<_> = requests.try_iter().collect();
        assert_eq!(
            asked
                .iter()
                .filter(|value| value.starts_with("input.submit"))
                .count(),
            4
        );
        assert!(
            asked
                .iter()
                .filter(|value| value.starts_with("input.submit"))
                .all(|value| value == "input.submit \"original\"")
        );
    }

    #[test]
    fn guarded_acceptance_after_failed_lookup_resolves_uncertainty() {
        let session = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        let input = Input {
            id: "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb".into(),
            text: "hi".into(),
            ..Default::default()
        };
        let receipt = format!(
            r#"{{"seq":1,"input":{{"id":"{}","seq":1}},"lineage":"journal"}}"#,
            input.id
        );
        let missing = reply("404 Not Found", r#"{"code":"not_found","error":"missing"}"#);
        let (client, requests, server) = recorded(vec![
            String::new(),
            String::new(),
            String::new(),
            missing,
            reply("200 OK", &receipt),
        ]);
        submit_until(
            &client,
            session,
            &input,
            Some("original"),
            Some(Duration::from_secs(10)),
            "resume",
        )
        .unwrap();
        server.join().unwrap();
        let asked: Vec<_> = requests.try_iter().collect();
        assert_eq!(asked.last().unwrap(), "input.submit \"original\"");
    }

    #[test]
    fn a_connection_without_frames_does_not_restart_the_outage_bound() {
        let mut lost = Some(Instant::now().checked_sub(Duration::from_secs(60)).unwrap());
        let mut outage = true;
        let bound = Some(Duration::from_secs(30));
        follow_signal(
            Signal::Connected,
            &mut lost,
            &mut outage,
            false,
            bound,
            "resume",
        )
        .unwrap();
        assert!(
            follow_signal(
                Signal::Lost("cut".into()),
                &mut lost,
                &mut outage,
                false,
                bound,
                "resume"
            )
            .is_err()
        );
    }

    #[test]
    fn changed_incarnation_in_replay_does_not_send_input() {
        let history = replay(false).replace(
            "\"cwd\":\"/\"",
            "\"cwd\":\"/\",\"incarnation\":\"replacement\"",
        );
        let (client, requests, server) =
            recorded(vec![reply("200 OK", ""), reply("200 OK", &history)]);
        let input = Input {
            id: "mine".into(),
            text: "hi".into(),
            ..Default::default()
        };
        let result = follow_turn(
            &client,
            "abc",
            TurnSubmission {
                input: &input,
                plan: false,
                guard: &Once::new(),
                expected: Some("original"),
            },
            "resume",
            Some(Duration::from_millis(300)),
            |_| Ok(()),
        );
        let error = result.unwrap_err().to_string();
        server.join().unwrap();
        assert!(error.contains("incarnation changed"), "{error}");
        assert!(error.contains("not sent"), "{error}");
        assert_eq!(requests.try_iter().count(), 2);
    }

    /// The status and the message a followed turn fails with.
    fn follow(client: &Client) -> (String, String) {
        match follow_plan(client, false).unwrap_err() {
            Error::Turn(status, message) => (status, message),
            error => panic!("no status: {error}"),
        }
    }

    fn follow_plan(client: &Client, plan: bool) -> Result<()> {
        let bound = Some(Duration::from_millis(300));
        let input = Input {
            id: "mine".into(),
            text: "Fix issue".into(),
            ..Input::default()
        };
        follow_turn(
            client,
            "abc",
            TurnSubmission {
                input: &input,
                plan,
                guard: &Once::new(),
                expected: None,
            },
            "ev resume abc",
            bound,
            |_| Ok(()),
        )
    }

    /// A replay of an idle session, or of one whose turn got in first,
    /// followed by the live marker.
    fn replay(busy: bool) -> String {
        let mut lines = vec![
            r#"{"seq":1,"time":"2026-10-31T00:00:00Z","type":"session","session":{"id":"abc","cwd":"/"}}"#,
        ];
        if busy {
            lines.push(r#"{"seq":2,"time":"2026-10-31T00:00:00Z","type":"turn.start","turn_start":{"id":"other"}}"#);
        }
        lines.push(r#"{"time":"2026-10-31T00:00:00Z","type":"live"}"#);
        lines.join("\n") + "\n"
    }

    #[test]
    fn unreadable_history_before_live_does_not_send_the_prompt() {
        let history = format!(
            "{{\"seq\":1,\"type\":\"message\",\"time\":1}}\n{}",
            replay(false).lines().last().unwrap()
        );
        let (client, requests, server) =
            recorded(vec![reply("200 OK", ""), reply("200 OK", &history)]);
        let (status, error) = follow(&client);
        server.join().unwrap();
        assert_eq!(status, "unreadable");
        assert!(error.contains("event 1"), "{error}");
        assert!(error.contains("not sent"), "{error}");
        assert_eq!(requests.try_iter().count(), 2);
    }

    #[test]
    fn unreadable_history_after_submit_reports_uncertain_outcome() {
        let history = format!(
            "{}{{\"seq\":2,\"type\":\"message\",\"time\":1}}\n",
            replay(false)
        );
        let (client, requests, server) = recorded(vec![
            reply("200 OK", ""),
            reply("200 OK", &history),
            reply("200 OK", "{}"),
        ]);
        let (status, error) = follow(&client);
        server.join().unwrap();
        assert_eq!(status, "unreadable");
        assert!(error.contains("event 2"), "{error}");
        assert!(error.contains("outcome"), "{error}");
        assert!(error.contains("ev resume abc"), "{error}");
        assert_eq!(requests.try_iter().count(), 3);
    }

    #[test]
    fn guarded_restart_emits_each_answer_once_and_rejects_changed_history() {
        let header = "{\"seq\":1,\"time\":\"2026-10-31T00:00:00Z\",\"type\":\"session\",\"session\":{\"id\":\"abc\",\"cwd\":\"/\",\"incarnation\":\"original\"}}\n";
        let body = r#"{"seq":2,"time":"2026-10-31T00:00:01Z","type":"input","input":{"id":"mine","mode":"queue","text":"Fix issue"}}
{"seq":3,"time":"2026-10-31T00:00:02Z","type":"turn.start","turn_start":{"id":"turn"}}
{"seq":4,"time":"2026-10-31T00:00:03Z","type":"message","message":{"role":"user","input":"mine","text":"Fix issue"}}
{"seq":5,"time":"2026-10-31T00:00:04Z","type":"message","message":{"role":"assistant","text":"first"}}
"#;
        let end = r#"{"seq":6,"time":"2026-10-31T00:00:05Z","type":"message","message":{"role":"assistant","text":"second"}}
{"seq":7,"time":"2026-10-31T00:00:06Z","type":"turn.end","turn_end":{"id":"turn","status":"done"}}
"#;
        let live = "{\"type\":\"live\",\"time\":\"2026-10-31T00:00:00Z\"}\n";
        let stream = |lineage: &str, body: &str| {
            reply("200 OK", body).replacen(
                "Content-Length:",
                &format!("X-Ev-Lineage: {lineage}\r\nContent-Length:"),
                1,
            )
        };
        let original = format!("{header}{body}");
        for recovered in [
            original.clone(),
            original.replace("first", "changed"),
            original.replace("original", "replacement"),
            format!("{header}{live}"),
        ] {
            let (client, requests, server) = recorded(vec![
                reply("200 OK", "{}"),
                stream("old", &format!("{header}{live}{body}")),
                reply(
                    "200 OK",
                    r#"{"seq":2,"input":{"id":"mine","seq":2},"lineage":"old"}"#,
                ),
                stream("new", ""),
                stream("new", &format!("{recovered}{end}")),
            ]);
            let mut answers = vec![];
            let input = Input {
                id: "mine".into(),
                text: "Fix issue".into(),
                mode: "queue".into(),
                ..Default::default()
            };
            let result = follow_turn(
                &client,
                "abc",
                TurnSubmission {
                    input: &input,
                    plan: false,
                    guard: &Once::new(),
                    expected: Some("original"),
                },
                "resume",
                Some(Duration::from_secs(3)),
                |event| {
                    if let Some(text) = crate::turn::final_text(event) {
                        answers.push(text.into_owned());
                    }
                    Ok(())
                },
            );
            if recovered == original {
                result.unwrap();
                assert_eq!(answers, ["first", "second"]);
            } else {
                assert!(
                    matches!(result, Err(Error::Turn(ref status, _)) if status == "reset"),
                    "{result:?}"
                );
                assert_eq!(answers, ["first"]);
            }
            server.join().unwrap();
            let requests: Vec<_> = requests.try_iter().collect();
            assert_eq!(
                requests[3..],
                [
                    "GET /v1/sessions/abc/events?after=5",
                    "GET /v1/sessions/abc/events?after=0"
                ]
            );
        }
    }

    #[test]
    fn reset_after_submit_reports_uncertain_outcome() {
        let (client, requests, server) = recorded(vec![
            reply("200 OK", ""),
            reply("200 OK", &replay(false)),
            reply("200 OK", "{}"),
            reply(
                "409 Conflict",
                r#"{"code":"cursor","error":"the log is shorter"}"#,
            ),
        ]);
        let (status, error) = follow(&client);
        server.join().unwrap();
        assert_eq!(status, "reset");
        assert!(error.contains("outcome is unknown"), "{error}");
        assert!(error.contains("before retrying"), "{error}");
        assert_eq!(requests.try_iter().count(), 4);
    }

    #[test]
    fn lost_after_submit_reports_uncertain_outcome() {
        let (client, requests, server) = recorded(vec![
            reply("200 OK", ""),
            reply("200 OK", &replay(false)),
            reply("200 OK", "{}"),
        ]);
        let (status, error) = follow(&client);
        server.join().unwrap();
        assert_eq!(status, "lost");
        assert!(error.contains("outcome is unknown"), "{error}");
        assert!(error.contains("before retrying"), "{error}");
        assert_eq!(requests.try_iter().count(), 3);
    }

    /// The session looked idle to `ev ask --id`, but the claim's replay
    /// shows work that got in first: no mode change and no input.
    #[test]
    fn a_plan_ask_that_finds_the_session_busy_changes_nothing() {
        let (client, requests, server) =
            recorded(vec![reply("200 OK", ""), reply("200 OK", &replay(true))]);
        match follow_plan(&client, true).unwrap_err() {
            Error::Turn(status, _) => assert_eq!(status, "busy"),
            error => panic!("no status: {error}"),
        }
        server.join().unwrap();
        let asked: Vec<_> = requests.try_iter().collect();
        assert_eq!(
            asked,
            ["control.claim", "GET /v1/sessions/abc/events?after=0"]
        );
    }

    #[test]
    fn a_refused_plan_mode_sends_no_input() {
        let (client, requests, server) = recorded(vec![
            reply("200 OK", ""),
            reply("200 OK", &replay(false)),
            reply(
                "409 Conflict",
                r#"{"code":"conflict","error":"Pause or clear the goal before changing Plan mode"}"#,
            ),
        ]);
        let error = follow_plan(&client, true).unwrap_err().to_string();
        assert!(error.contains("cannot enter Plan mode"), "{error}");
        assert!(error.contains("Pause or clear the goal"), "{error}");
        assert!(error.contains("not sent"), "{error}");
        server.join().unwrap();
        let asked: Vec<_> = requests.try_iter().collect();
        assert_eq!(
            asked,
            [
                "control.claim",
                "GET /v1/sessions/abc/events?after=0",
                "planning.set"
            ]
        );
    }

    /// A rewound log replays requests this client already saw as its own.
    #[test]
    fn a_reset_history_ends_the_turn_instead_of_replaying_it() {
        let event = r#"{"seq":1,"time":"2026-10-31T00:00:00Z","type":"session","session":{"id":"abc","cwd":"/"}}"#;
        let (client, _server) = scripted(vec![
            reply("200 OK", ""),
            reply("200 OK", &format!("{event}\n")),
            reply(
                "409 Conflict",
                r#"{"code":"cursor","error":"the log is shorter"}"#,
            ),
        ]);
        let (status, error) = follow(&client);
        assert_eq!(status, "reset");
        assert!(error.contains("history was reset"), "{error}");
        assert!(error.contains("ev resume abc"), "{error}");
    }

    #[test]
    fn a_server_that_stays_gone_ends_the_turn_within_the_bound() {
        // answers the claim, ends the stream, and then the port refuses.
        let (client, server) = scripted(vec![reply("200 OK", ""), reply("200 OK", "")]);
        let (status, error) = follow(&client);
        server.join().unwrap();
        assert_eq!(status, "lost");
        assert!(error.contains("ev resume abc"), "{error}");
        assert!(error.contains("unreachable"), "{error}");
    }

    #[test]
    fn an_earlier_turn_is_not_the_inputs_own() {
        let message = |value: &Value| delivered_input(&event(TYPE_MESSAGE, value)).to_owned();
        assert_eq!(message(&json!({"role": "user", "input": "mine"})), "mine");
        // a turn opening's voice context names no input.
        assert_eq!(message(&json!({"role": "user", "text": "mine"})), "");
        assert_eq!(message(&json!({"role": "assistant", "input": "mine"})), "");
        assert_eq!(delivered_input(&event(TYPE_TURN_END, &Value::Null)), "");
    }
}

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
