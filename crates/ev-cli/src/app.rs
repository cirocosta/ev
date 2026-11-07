use std::io::{IsTerminal, Read, Write};
use std::ops::ControlFlow;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ev_client::{Client, Create, Endpoint, SessionInfo, Signal};
use ev_protocol::{
    Answer, Change, Decision, Input, TYPE_APPROVAL, TYPE_DISCARD, TYPE_LIVE, TYPE_MESSAGE,
    TYPE_QUESTION, TYPE_TURN_END,
};

use crate::{BUILD, Error, Result, args::Args, paths::Paths, selection::single_line, terminal};

/// The commands a person may mean; `worker` is not one.
const COMMANDS: &[&str] = &[
    "ask", "close", "compute", "decide", "dictate", "help", "machines", "mcp", "pod", "remote",
    "restart", "resume", "serve", "sessions", "stop", "version", "view", "vm", "volumes",
];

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
            if alone || input.len() == 2 && COMMANDS.contains(&input[1].as_str()) =>
        {
            return Err(Error::Help);
        }
        // these take no prompt for a -h to belong to.
        Some("help" | "version")
            if input.len() == 2 && matches!(input[1].as_str(), "--help" | "-h" | "-help") =>
        {
            return Err(Error::Help);
        }
        Some("worker") => return crate::worker::run(&input[1..]),
        Some("vm") => return crate::vm::run(&input[1..]),
        _ => {}
    }
    let app = App {
        paths: Paths::find()?,
        client_id: ev_client::new_client_id("ev-cli"),
    };
    let (command, rest) = input
        .split_first()
        .map_or(("", input), |(command, rest)| (command.as_str(), rest));
    match command {
        "serve" => app.serve(rest),
        "stop" | "restart" => {
            let booleans: &[&str] = if command == "restart" {
                &["force"]
            } else {
                &[]
            };
            let args = Args::plain(rest, &[], booleans)?;
            no_words(&args)?;
            let client = app.paths.client(&app.client_id);
            if command == "restart" {
                app.paths.restart(&client, args.flag("force"))?;
            } else {
                app.paths.stop(&client)?;
            }
            Ok(())
        }
        "remote" => app.remote(rest),
        "view" => app.view(rest),
        "dictate" => crate::dictate::run(rest, &app.paths),
        "ask" => app.ask(rest),
        // its exit status 1 means no, so failures take another, and only
        // a yes exits 0, help included.
        "decide" => app.judge(rest).map_err(|error| match error {
            Error::Help => Error::Usage("decide answers a question, not --help".into()),
            Error::Usage(_) | Error::Child(_) | Error::Failed(_) => error,
            error => Error::Failed(error.to_string()),
        }),
        "sessions" => app.sessions(rest),
        "volumes" => app.volumes(rest),
        "machines" => app.machines(rest),
        "compute" => app.compute(rest),
        "mcp" => app.mcp(rest),
        "close" => app.close(rest),
        "pod" => app.pod(rest),
        "resume" => app.interactive(command, rest),
        _ => app.interactive("", input),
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

impl App {
    fn serve(&self, input: &[String]) -> Result<()> {
        let args = Args::plain(input, &["listen"], &["tailscale"])?;
        no_words(&args)?;
        let mut config = ev_server::Config::new(
            self.paths.state.clone(),
            self.paths.config.clone(),
            std::env::current_dir().map_err(|error| Error::at("the working directory", error))?,
        );
        BUILD.clone_into(&mut config.build);
        config.tailscale = args.has("tailscale").then(|| args.flag("tailscale"));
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
        if let Some(directory) = remote.strip_prefix("vm:") {
            if directory.is_empty() {
                return Err(Error::Usage("vm: requires a state directory".into()));
            }
            let client = crate::vm::client(Path::new(directory), &self.client_id)?;
            check(&client)?;
            return Ok(client);
        }
        if remote.is_empty() || remote == "local" {
            return self.paths.local(&self.client_id, true);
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
        let local = self.paths.local(&self.client_id, true)?;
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
        // an unset "$ID" in a script must not reach the newest session.
        if reference.is_empty() {
            return Err(Error::Usage(
                "session ID is empty; give an ID, a unique prefix, or last".into(),
            ));
        }
        let client = self.connect(args.get("remote"))?;
        let cwd = if reference == "last" {
            self.cwd(&client, args)?
        } else {
            String::new()
        };
        let directory = (!cwd.is_empty()).then_some(cwd.as_str());
        if let Some(session) = crate::selection::select(client.list()?, reference, directory)? {
            return Ok((client, session, args.get("remote").to_owned()));
        }
        if args.get("remote").is_empty() && reference != "last" {
            let servers: Vec<_> = ev_client::discover(&client)?
                .into_iter()
                .filter(|server| !server.local)
                .collect();
            let mut found = Vec::new();
            for (server, sessions) in crate::selection::lists(&servers) {
                if let Ok(sessions) = sessions
                    && let Some(session) = crate::selection::select(sessions, reference, None)?
                {
                    found.push((server.client, session, server.machine));
                }
            }
            if found.len() == 1 {
                return Ok(found.pop().expect("one session"));
            }
            if found.len() > 1 {
                return Err(Error::Usage(format!(
                    "session prefix {reference:?} is ambiguous across machines"
                )));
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
        std::env::vars_os()
            .filter_map(|(key, value)| {
                Some(format!(
                    "{}={}",
                    key.into_string().ok()?,
                    value.into_string().ok()?
                ))
            })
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
            Ok(cwd.to_string_lossy().into_owned())
        } else if path.is_empty() || Path::new(path).is_absolute() {
            Ok(path.to_owned())
        } else {
            Err(Error::Usage(
                "--cwd of a remote session must be an absolute path on the server".into(),
            ))
        }
    }

    fn ask(&self, input: &[String]) -> Result<()> {
        let args = Args::parse(input, &[], &[])?;
        if args.continues() {
            keeps_permissions(&args)?;
            if args.has("cwd") {
                return Err(Error::Usage(
                    "--id continues a session in its own directory; it excludes --cwd".into(),
                ));
            }
        }
        let prompt = words_or_stdin(&args)?;
        if prompt.is_empty() {
            return Err(Error::Usage("ask requires a prompt".into()));
        }
        let (client, session) = if args.continues() {
            let (client, session, _) = self.locate(&args, args.get("id"))?;
            (client, session)
        } else {
            let client = self.connect(args.get("remote"))?;
            let session = self.create(&client, &args)?;
            (client, session)
        };
        // only the turn ahead can end this wait, and it needs the person whose
        // request it is to keep control; this ask must not answer for them.
        if matches!(session.status.as_str(), "approval" | "question") {
            return Err(Error::Message(format!(
                "the session waits on a person; {} answers it",
                resume_command(&args, &session.id)
            )));
        }
        if args.continues() {
            configure(&client, &session.id, &args)?;
        }
        say!("ev: session {}", session.id);
        self.run_ask(&client, &args, &session.id, &prompt)
    }

    /// `ev decide`: an ask whose answer is Jev's, as JSON on stdout.
    fn judge(&self, input: &[String]) -> Result<()> {
        let args = Args::parse(input, &[], &[])?;
        args.check_retry()?;
        let question = words_or_stdin(&args)?;
        if question.is_empty() {
            return Err(Error::Usage("decide requires a question".into()));
        }
        let questions = crate::judge::questions(&question)?;
        let prompt = crate::judge::prompt(&question, &questions)?;
        let client = self.connect(args.get("remote"))?;
        let session = self.create(&client, &args)?;
        say!("ev: session {}", session.id);
        let mut transcript = crate::judge::Transcript::default();
        self.run_turn(&client, &args, &session.id, &prompt, |event| {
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

    fn sessions(&self, input: &[String]) -> Result<()> {
        let args = Args::plain(input, &["remote", "status"], &["top-level"])?;
        no_words(&args)?;
        let statuses = args.get("status").split(',').collect::<Vec<_>>();
        if args.has("status")
            && statuses.iter().any(|status| {
                ![
                    "idle",
                    "running",
                    "approval",
                    "question",
                    "closed",
                    "provisioning",
                ]
                .contains(status)
            })
        {
            return Err(Error::Usage("--status must be a comma-separated list of idle,running,approval,question,closed,provisioning".into()));
        }
        let client = self.connect(args.get("remote"))?;
        let servers = if args.get("remote").is_empty() {
            ev_client::discover(&client)?
        } else {
            vec![ev_client::Server {
                machine: args.get("remote").into(),
                client: client.clone(),
                local: self.local_client(&client),
                host: None,
                build: String::new(),
            }]
        };
        let mut out = std::io::stdout();
        writeln!(
            out,
            "ID\tMACHINE\tPARENT\tSTATUS\tUPDATED\tDIRECTORY\tTITLE"
        )?;
        for (server, sessions) in crate::selection::lists(&servers) {
            let mut sessions = match sessions {
                Ok(sessions) => sessions,
                Err(error) if !server.local => {
                    say!("ev: {}: {}", server.machine, Error::Client(error));
                    continue;
                }
                Err(error) => return Err(error.into()),
            };
            sessions.sort_by_key(|session| std::cmp::Reverse(session.updated));
            for session in sessions {
                if args.has("status") && !statuses.contains(&session.status.as_str())
                    || args.flag("top-level") && session.parent.is_some()
                {
                    continue;
                }
                // a pod session runs on its machine's cluster context.
                let machine = session.pod.as_ref().map_or_else(
                    || server.machine.clone(),
                    |pod| format!("{}/{}", server.machine, pod.context),
                );
                writeln!(
                    out,
                    "{}\t{}\t{}\t{}\t{}\t{}\t{}",
                    session.id,
                    single_line(&machine),
                    session
                        .parent
                        .as_ref()
                        .map_or("-", |parent| parent.session.as_str()),
                    single_line(&session.status),
                    crate::time::session(&session.updated),
                    single_line(&session.cwd),
                    single_line(session.display_title())
                )?;
            }
        }
        Ok(())
    }

    fn machines(&self, input: &[String]) -> Result<()> {
        let args = Args::plain(input, &[], &[])?;
        no_words(&args)?;
        let local = self.paths.local(&self.client_id, true)?;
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
    fn pod(&self, input: &[String]) -> Result<()> {
        let args = crate::pod::arguments(input)?;
        let (_, session, machine) = self.locate(&args, &args.words[0])?;
        crate::pod::open(&session, !machine.is_empty())
    }

    fn close(&self, input: &[String]) -> Result<()> {
        // --cwd chooses the directory whose last session `last` names.
        let args = Args::plain(
            input,
            &["remote", "cwd"],
            &["keep-workspace", "discard-workspace"],
        )?;
        if args.words.len() != 1 || args.flag("keep-workspace") && args.flag("discard-workspace") {
            return Err(Error::Usage(
                "close requires one session ID and at most one of --keep-workspace or --discard-workspace"
                    .into(),
            ));
        }
        let (client, session, machine) = self.locate(&args, &args.words[0])?;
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
        eprintln!("ev: closed {}", session.id);
        if let Some(volume) = &session.volume
            && !machine.is_empty()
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
                        input.directory,
                        copy.display()
                    );
                }
            }
        }
        Ok(())
    }

    fn interactive(&self, command: &str, input: &[String]) -> Result<()> {
        let mut args = if command == "resume" {
            Args::promptless(input, &[], &["compact"])?
        } else {
            Args::parse(input, &[], &["compact"])?
        };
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
            let (client, session, machine) = self.locate(&args, reference)?;
            configure(&client, &session.id, &args)?;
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
            let prompt = words_or_stdin(&args)?;
            if !terminal_available() && prompt.is_empty() {
                return Err(Error::Message(
                    "the interactive client needs a terminal on stdin and stdout and a TERM other than dumb; pass a prompt, or use ev ask in scripts".into(),
                ));
            }
            let client = self.connect(args.get("remote"))?;
            let session = self.create(&client, &args)?;
            (client, session, prompt)
        };
        if !terminal_available() {
            say!("ev: session {}", session.id);
            return self.run_ask(&client, &args, &session.id, &prompt);
        }
        terminal::run(self, client, session, args, prompt)
    }

    fn run_ask(&self, client: &Client, args: &Args, session: &str, prompt: &str) -> Result<()> {
        self.run_turn(client, args, session, prompt, |event| {
            if let Some(message) = event.message.as_ref()
                && message.role == "assistant"
                && message.tool_calls.is_empty()
                && !message.text.is_empty()
            {
                writeln!(
                    std::io::stdout(),
                    "{}",
                    terminal::unmark(&message.text, &message.marks).trim()
                )?;
            }
            Ok(())
        })
    }

    /// Runs `prompt` as one input with no person attending, showing
    /// `observe` each message and code-mode call after it.
    fn run_turn(
        &self,
        client: &Client,
        args: &Args,
        session: &str,
        prompt: &str,
        observe: impl FnMut(&ev_protocol::Event) -> Result<()>,
    ) -> Result<()> {
        let resume = resume_command(args, session);
        let restart = || {
            if self.local_client(client) {
                self.paths.revive(client)
            } else {
                Ok(())
            }
        };
        let outage = Outage::new(LOST_SERVER_BOUND, &resume, &restart);
        let input = Input {
            id: ev_client::new_input_id(),
            text: prompt.to_owned(),
            mode: "queue".into(),
            ..Input::default()
        };
        let progress = Arc::new(Mutex::new(Progress::default()));
        interrupt_on_signal(
            client.clone(),
            session.to_owned(),
            input.id.clone(),
            progress.clone(),
            resume.clone(),
        );
        let result = follow_turn(client, session, &input, &progress, outage, observe);
        // the signal's watcher owns the exit; this bound outlives only its death.
        if STOPPING.load(Ordering::Acquire) {
            std::thread::sleep(2 * STOP_WAIT);
        }
        result
    }

    fn view(&self, input: &[String]) -> Result<()> {
        let replace = input.first().is_some_and(|word| word == "--exec");
        let input = if replace { &input[1..] } else { input };
        let launch = crate::view::directory(input)?;
        let mut forwarded = input.to_vec();
        if crate::view::needs_server(input) {
            let client = self
                .paths
                .local(&self.client_id, !replace && !crate::view::window(input))?;
            if let Some(directory) = launch {
                let session = crate::view::session(&client, &directory, self.environment(&client))?;
                writeln!(
                    std::io::stdout(),
                    "ev session {} on local | {}",
                    session.id,
                    session.cwd
                )?;
                forwarded = vec!["open".into(), "--local".into(), session.id];
            }
        }
        self.start_viewer(&forwarded, replace)
    }

    fn start_viewer(&self, args: &[String], replace: bool) -> Result<()> {
        const VIEWER: &str = "ev-view";
        let executable = std::env::current_exe()?;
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
        command
            .args(args)
            .env("EV_STATE", &self.paths.state)
            .env("EV_HOME", &self.paths.config)
            .env("CODEX_HOME", &self.paths.codex)
            .env("EV_BIN", &executable)
            .env_remove("EV_VIEW_EXEC");
        if replace {
            command.env("EV_VIEW_EXEC", "1");
            return Err(command.exec().into());
        }
        if crate::view::window(args) {
            command
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .process_group(0)
                .spawn()?;
            return Ok(());
        }
        let status = command.status().map_err(|error| {
            Error::Message(format!(
                "cannot start {VIEWER}: {error}; install it beside ev"
            ))
        })?;
        crate::pod::exited(status)
    }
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

/// Applies the session flags the server can change on an existing session.
fn configure(client: &Client, session: &str, args: &Args) -> Result<()> {
    let change = Change {
        provider: args.get("provider").to_owned(),
        model: args.get("model").to_owned(),
        effort: args.get("effort").to_owned(),
    };
    if change == Change::default() {
        return Ok(());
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
    Ok(())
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
            Some(approval) => client.decide(
                session,
                &Decision {
                    approval: approval.id.clone(),
                    reason: "an unattended session cannot ask for approval".into(),
                    ..Decision::default()
                },
            ),
            None => Ok(()),
        },
        TYPE_QUESTION => match event.question.as_ref() {
            Some(question) => client.answer(
                session,
                &Answer {
                    question: question.id.clone(),
                    answers: vec![ev_protocol::Reply::default(); question.questions.len()],
                    ..Answer::default()
                },
            ),
            None => Ok(()),
        },
        _ => Ok(()),
    }
}

/// The command that returns to `session`.
pub(crate) fn resume_command(args: &Args, session: &str) -> String {
    match args.get("remote") {
        "" => format!("ev resume {session}"),
        remote => format!("ev resume --remote {remote} {session}"),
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

/// How long the report gets to reach a stderr that may be full.
const REPORT_WAIT: Duration = Duration::from_millis(100);

/// Set once a signal told this process to stop, when no more is submitted.
static STOPPING: AtomicBool = AtomicBool::new(false);

/// What the follow learned that a signal's watcher acts on.
#[derive(Default)]
struct Progress {
    stage: Stage,
    /// The session's running subagents, which a stop leaves running.
    children: usize,
}

impl Progress {
    fn observe(&mut self, state: &ev_protocol::State, delivered: bool) {
        self.children = state
            .delegations
            .iter()
            .filter(|delegation| !delegation.paused && !delegation.terminal())
            .count();
        if delivered {
            self.stage = Stage::Delivered;
        }
    }
}

/// How far the input got. Before delivery, a running turn is not its own.
#[derive(Clone, Copy, Default)]
enum Stage {
    #[default]
    Unsent,
    Queued,
    Delivered,
    Withdrawn,
}

/// Submits the input, unless a signal came first. The lock spans the request,
/// so that a signal finds the input sent or not, never on its way.
fn submit_unless_stopping(
    client: &Client,
    session: &str,
    input: &Input,
    progress: &Mutex<Progress>,
) -> std::result::Result<(), ev_client::Error> {
    let mut progress = progress.lock().unwrap();
    if STOPPING.load(Ordering::Acquire) {
        return Ok(());
    }
    progress.stage = Stage::Queued;
    client.submit(session, input)
}

/// Stopping `ev ask` means stopping its work: a script's Ctrl-C or a
/// supervisor's SIGTERM should not leave a turn spending tokens unseen. A
/// second signal exits without waiting for the server. This thread never
/// writes to stderr itself, so a blocked stderr cannot keep ev alive.
fn interrupt_on_signal(
    client: Client,
    session: String,
    input: String,
    progress: Arc<Mutex<Progress>>,
    resume: String,
) {
    use tokio::signal::unix::{SignalKind, signal};
    std::thread::spawn(move || {
        let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
        else {
            return;
        };
        runtime.block_on(async {
            // with no handler the signal's default action still ends ev.
            let (Ok(mut interrupt), Ok(mut terminate)) = (
                signal(SignalKind::interrupt()),
                signal(SignalKind::terminate()),
            ) else {
                return;
            };
            let code = tokio::select! {
                _ = interrupt.recv() => 130,
                _ = terminate.recv() => 143,
            };
            STOPPING.store(true, Ordering::Release);
            let fallback =
                format!("ev: the input may still be queued or running; {resume} shows it");
            let (report, stopped) = tokio::sync::oneshot::channel();
            std::thread::spawn(move || {
                let _ = report.send(stop_turn(&client, &session, &input, &progress, &resume));
            });
            let line = tokio::select! {
                report = stopped => report.ok(),
                _ = interrupt.recv() => None,
                _ = terminate.recv() => None,
                () = tokio::time::sleep(STOP_WAIT) => None,
            }
            .unwrap_or(fallback);
            let (wrote, written) = tokio::sync::oneshot::channel();
            std::thread::spawn(move || {
                say!("{line}");
                let _ = wrote.send(());
            });
            let _ = tokio::time::timeout(REPORT_WAIT, written).await;
            std::process::exit(code);
        });
    });
}

/// Withdraws the input or, once delivered, interrupts until no turn runs,
/// and reports the result. The watcher bounds how long this takes.
fn stop_turn(
    client: &Client,
    session: &str,
    input: &str,
    progress: &Mutex<Progress>,
    resume: &str,
) -> String {
    let failed = |action: &str, error: ev_client::Error| {
        let error = Error::Client(error);
        format!("ev: cannot {action}: {error}; it may still run; {resume} shows it")
    };
    // the lock waits out a submit in flight.
    match progress.lock().unwrap().stage {
        Stage::Unsent => {
            return format!("ev: the input was not sent; {resume} continues the session");
        }
        Stage::Queued => {
            if let Err(error) = client.discard(session, input) {
                return failed("withdraw the input", error);
            }
        }
        Stage::Delivered | Stage::Withdrawn => {}
    }
    // the server accepts a discard of input delivered first, so the follow
    // says which of the two happened.
    loop {
        match progress.lock().unwrap().stage {
            Stage::Withdrawn => {
                return format!(
                    "ev: withdrew the queued input, which will not run; {resume} continues the session"
                );
            }
            Stage::Delivered => break,
            Stage::Unsent | Stage::Queued => {}
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let mut interrupted = false;
    loop {
        let sessions = match client.list() {
            Ok(sessions) => sessions,
            Err(error) => return failed("interrupt the turn", error),
        };
        let Some(listed) = sessions.iter().find(|listed| listed.id == session) else {
            return format!("ev: the turn may still be running; {resume} shows it");
        };
        if listed.turn.is_empty() {
            let mut report = if interrupted {
                format!("ev: interrupted the turn; {resume} continues the session")
            } else {
                format!("ev: no turn was running; {resume} continues the session")
            };
            if let Some(shells) = shells_left(listed.shells, &format!("ev close {session}")) {
                report = format!("{report}\n{shells}");
            }
            let children = progress.lock().unwrap().children;
            if children > 0 {
                report = format!(
                    "{report}\nev: subagents still running: {children}; each result starts another turn; {resume} shows them"
                );
            }
            return report;
        }
        if let Err(error) = client.interrupt(session, "") {
            return failed("interrupt the turn", error);
        }
        interrupted = true;
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// How long an unattended turn retries a server it lost: enough for a
/// restart to finish, short enough that a script learns the server is gone.
const LOST_SERVER_BOUND: Duration = Duration::from_secs(30);

/// A follow's loss of its server: said once, with one attempt to restart
/// it, and given up on after a bound.
struct Outage<'a> {
    bound: Duration,
    resume: &'a str,
    restart: &'a dyn Fn() -> Result<()>,
    restartable: bool,
    since: Option<Instant>,
    happened: bool,
}

impl<'a> Outage<'a> {
    fn new(bound: Duration, resume: &'a str, restart: &'a dyn Fn() -> Result<()>) -> Self {
        Self {
            bound,
            resume,
            restart,
            restartable: true,
            since: None,
            happened: false,
        }
    }

    fn connected(&mut self) {
        if self.since.take().is_some() {
            say!("ev: reconnected");
        }
    }

    fn lost(&mut self, reason: &str) -> Result<()> {
        let since = *self.since.get_or_insert_with(|| {
            say!(
                "ev: lost the server: {reason}; retrying for up to {}s",
                self.bound.as_secs()
            );
            self.happened = true;
            Instant::now()
        });
        // a killed server can hold its lock past the first loss, when a restart
        // does nothing, so keep trying until one is refused.
        if self.restartable
            && let Err(error) = (self.restart)()
        {
            self.restartable = false;
            say!("ev: cannot restart the server: {error}");
        }
        if since.elapsed() < self.bound {
            return Ok(());
        }
        Err(Error::Message(format!(
            "the server stayed unreachable for {}s: {reason}; {} reconnects to the session",
            self.bound.as_secs(),
            self.resume
        )))
    }

    /// A rewound log: its replay would pass for this input's own events.
    fn reset(&self) -> Error {
        Error::Message(format!(
            "the session's history was reset; {} continues the session",
            self.resume
        ))
    }

    /// A turn's failure, with the way back once the server was lost: the
    /// person cannot tell what became of the session otherwise.
    fn failure(&self, outcome: String) -> Error {
        Error::Message(if self.happened {
            format!("{outcome}; {} continues the session", self.resume)
        } else {
            outcome
        })
    }
}

/// Submits `prompt` as one input and returns once the turn and the
/// delegations it started are done.
fn follow_turn(
    client: &Client,
    session: &str,
    input: &Input,
    progress: &Mutex<Progress>,
    mut outage: Outage<'_>,
    mut observe: impl FnMut(&ev_protocol::Event) -> Result<()>,
) -> Result<()> {
    client.claim(session)?;
    let mut submitted = false;
    let mut delivery = Delivery::new(&input.id);
    let mut completed = false;
    let mut state = ev_protocol::State::default();
    let mut failed = None;
    client.follow(session, 0, |signal| {
        match &signal {
            Signal::Connected => outage.connected(),
            Signal::Lost(reason) => {
                if let Err(error) = outage.lost(reason) {
                    failed = Some(error);
                    return ControlFlow::Break(());
                }
            }
            Signal::Reset => {
                failed = Some(outage.reset());
                return ControlFlow::Break(());
            }
            _ => {}
        }
        if let Signal::Event(event) = signal {
            if event.persisted()
                && let Err(error) = state.apply(&event)
            {
                failed = Some(Error::Message(format!(
                    "cannot fold session history: {error}"
                )));
                return ControlFlow::Break(());
            }
            let owned = delivery.owns(&event);
            progress.lock().unwrap().observe(&state, delivery.delivered);
            let result = match event.kind.as_str() {
                TYPE_LIVE if !submitted => {
                    submitted = true;
                    submit_unless_stopping(client, session, input, progress)
                }
                ev_protocol::TYPE_CHILD_ACTIVITY => {
                    if let Some(activity) = event.child_activity {
                        say!("{}", crate::terminal::child_activity(&activity));
                    }
                    Ok(())
                }
                TYPE_MESSAGE | ev_protocol::TYPE_CODEMODE_CALL if owned => {
                    if let Err(error) = observe(&event) {
                        failed = Some(error);
                        return ControlFlow::Break(());
                    }
                    Ok(())
                }
                TYPE_APPROVAL | TYPE_QUESTION if owned => {
                    unattended_response(client, session, &event)
                }
                TYPE_DISCARD
                    if event
                        .discard
                        .as_ref()
                        .is_some_and(|discard| discard.input == input.id) =>
                {
                    progress.lock().unwrap().stage = Stage::Withdrawn;
                    failed = Some(Error::Message("the input did not run".into()));
                    return ControlFlow::Break(());
                }
                TYPE_TURN_END if owned => {
                    if let Some(end) = event.turn_end.as_ref().filter(|end| end.status != "done") {
                        failed = Some(outage.failure(terminal::turn_outcome(end)));
                        return ControlFlow::Break(());
                    }
                    if !state.delegations.iter().any(|delegation| {
                        !delegation.paused && (!delegation.terminal() || !delegation.delivered)
                    }) {
                        completed = true;
                        return ControlFlow::Break(());
                    }
                    Ok(())
                }
                _ => Ok(()),
            };
            if let Err(error) = result {
                failed = Some(error.into());
                return ControlFlow::Break(());
            }
        }
        ControlFlow::Continue(())
    })?;
    if let Some(error) = failed {
        Err(error)
    } else if !completed {
        Err(Error::Message(
            "session closed before the input completed".into(),
        ))
    } else {
        Ok(())
    }
}

/// Which events belong to one input. A session resumed with --id may
/// still be running an earlier turn when the input is queued, so only
/// what follows the message that delivered the input is its own.
struct Delivery<'a> {
    input: &'a str,
    delivered: bool,
}

impl<'a> Delivery<'a> {
    const fn new(input: &'a str) -> Self {
        Self {
            input,
            delivered: false,
        }
    }

    fn owns(&mut self, event: &ev_protocol::Event) -> bool {
        if self.delivered {
            return true;
        }
        self.delivered = event.kind == TYPE_MESSAGE
            && event
                .message
                .as_ref()
                .is_some_and(|message| message.role == "user" && message.input == self.input);
        false
    }
}

/// The prompt in the arguments, or else on stdin when it is no terminal.
fn words_or_stdin(args: &Args) -> Result<String> {
    // a blank prompt is a usage error: the server would drop it unseen.
    let prompt = args.words.join(" ").trim().to_owned();
    if prompt.is_empty() && !std::io::stdin().is_terminal() {
        return Ok(prompt_from(std::io::stdin())?.trim().to_owned());
    }
    Ok(prompt)
}

/// The limit comes before decoding: a cut inside a character would
/// otherwise report invalid UTF-8 instead of the size.
fn prompt_from(input: impl Read) -> Result<String> {
    let mut prompt = Vec::new();
    input.take((2 << 20) + 1).read_to_end(&mut prompt)?;
    if prompt.len() > 2 << 20 {
        return Err(Error::Usage("prompt exceeds 2 MiB".into()));
    }
    String::from_utf8(prompt).map_err(|_| Error::Usage("prompt is not valid UTF-8".into()))
}

/// Why words that begin with a command, or nearly, are no prompt. An exact
/// command gets here only behind a flag: run reads the first argument.
fn misspelled(words: &[String]) -> Option<String> {
    let command = match words {
        [word] => near_command(word),
        // the usual form of the commands that take a session.
        [word, id] if id == "last" || id.bytes().all(|byte| byte.is_ascii_hexdigit()) => {
            near_command(word).filter(|command| matches!(*command, "close" | "resume" | "pod"))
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

/// The command a word is, or is likely a typo of: neighbouring letters
/// swapped, or at most two letters dropped from a long command. Other edits
/// reach real words, such as remove, server, clone, and step.
fn near_command(word: &str) -> Option<&'static str> {
    COMMANDS.iter().copied().find(|command| {
        let swapped = (1..command.len()).any(|index| {
            let mut letters = command.as_bytes().to_vec();
            letters.swap(index - 1, index);
            letters == word.as_bytes()
        });
        let mut letters = command.chars();
        // the first letter stays: restart less two letters is start.
        let dropped = command.len() >= 7
            && word.len() + 2 >= command.len()
            && word.as_bytes().first() == command.as_bytes().first()
            && word
                .chars()
                .all(|letter| letters.any(|next| next == letter));
        word == *command || swapped || dropped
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

    #[test]
    fn oversized_prompts_report_their_size_even_mid_character() {
        let large = "é".repeat((1 << 20) + 1);
        let error = prompt_from(large.as_bytes()).unwrap_err();
        assert!(error.to_string().contains("exceeds 2 MiB"), "{error}");
        assert_eq!(prompt_from("ok".as_bytes()).unwrap(), "ok");
        assert!(prompt_from(&b"\xff"[..]).is_err());
    }

    #[test]
    fn only_likely_typos_are_taken_for_commands() {
        for (word, command) in [
            ("sesions", "sessions"),
            ("sesion", "sessions"),
            ("sessoins", "sessions"),
            ("volume", "volumes"),
            ("clsoe", "close"),
            ("resmue", "resume"),
            ("mpc", "mcp"),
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
            "top",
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
        ] {
            assert_eq!(near_command(word), None, "{word}");
        }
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
        use std::io::{BufRead, BufReader, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            for response in responses {
                let (socket, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(socket);
                let mut length = 0;
                loop {
                    let mut line = String::new();
                    reader.read_line(&mut line).unwrap();
                    if let Some(value) = line.to_lowercase().strip_prefix("content-length: ") {
                        length = value.trim().parse().unwrap();
                    }
                    if line == "\r\n" {
                        break;
                    }
                }
                let mut request = vec![0; length];
                reader.read_exact(&mut request).unwrap();
                reader.get_mut().write_all(response.as_bytes()).unwrap();
            }
        });
        (
            Client::new(Endpoint::Tcp(address.to_string()), "fixture"),
            server,
        )
    }

    fn reply(status: &str, body: &str) -> String {
        format!(
            "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
    }

    fn follow(client: &Client, outage: Outage<'_>) -> String {
        let progress = Mutex::default();
        follow_turn(client, "abc", &Input::default(), &progress, outage, |_| {
            Ok(())
        })
        .unwrap_err()
        .to_string()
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
        let restart = || Ok(());
        let outage = Outage::new(Duration::from_millis(300), "ev resume abc", &restart);
        let error = follow(&client, outage);
        assert!(error.contains("history was reset"), "{error}");
        assert!(error.contains("ev resume abc"), "{error}");
    }

    #[test]
    fn a_server_that_stays_gone_ends_the_turn_within_the_bound() {
        // answers the claim, ends the stream, and then the port refuses.
        let (client, server) = scripted(vec![reply("200 OK", ""), reply("200 OK", "")]);
        let restarts = std::cell::Cell::new(0);
        let restart = || {
            restarts.set(restarts.get() + 1);
            Err(Error::Message("no way to restart".into()))
        };
        let outage = Outage::new(Duration::from_millis(300), "ev resume abc", &restart);
        let error = follow(&client, outage);
        server.join().unwrap();
        assert!(error.contains("ev resume abc"), "{error}");
        assert!(error.contains("unreachable"), "{error}");
        assert_eq!(restarts.get(), 1, "a refused restart is not repeated");
    }

    /// A killed server can hold its lock past the first loss, when a restart
    /// does nothing: the next loss must try again.
    #[test]
    fn a_restart_is_retried_until_it_can_run() {
        let attempts = std::cell::Cell::new(0);
        let restart = || {
            attempts.set(attempts.get() + 1);
            Ok(())
        };
        let mut outage = Outage::new(Duration::from_secs(60), "ev resume abc", &restart);
        outage.lost("gone").unwrap();
        outage.lost("gone").unwrap();
        assert_eq!(attempts.get(), 2);
    }

    #[test]
    fn an_earlier_turn_is_not_the_inputs_own() {
        let mut delivery = Delivery::new("mine");
        // a turn of a resumed session, still running when the input queued.
        for event in [
            event(TYPE_MESSAGE, &json!({"role": "user", "input": "earlier"})),
            // a turn opening's voice context names no input.
            event(
                TYPE_MESSAGE,
                &json!({"role": "user", "voice": true, "text": "mine"}),
            ),
            event(TYPE_MESSAGE, &json!({"role": "assistant", "text": "yes"})),
            event(TYPE_TURN_END, &Value::Null),
            event(TYPE_MESSAGE, &json!({"role": "user", "input": "mine"})),
        ] {
            assert!(!delivery.owns(&event), "{event:?}");
        }
        let reply = event(TYPE_MESSAGE, &json!({"role": "assistant", "text": "no"}));
        assert!(delivery.owns(&reply));
        assert!(delivery.owns(&event(TYPE_TURN_END, &Value::Null)));
    }
}
