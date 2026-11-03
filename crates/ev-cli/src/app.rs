use std::io::{IsTerminal, Read, Write};
use std::ops::ControlFlow;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use ev_client::{Client, Create, Endpoint, SessionInfo, Signal};
use ev_protocol::{
    Answer, Decision, Input, TYPE_APPROVAL, TYPE_DISCARD, TYPE_LIVE, TYPE_MESSAGE, TYPE_QUESTION,
    TYPE_TURN_END,
};

use crate::selection::single_line;
use crate::{BUILD, Error, Result, args::Args, paths::Paths, terminal};

pub fn run(input: &[String]) -> Result<()> {
    if matches!(
        input.first().map(String::as_str),
        Some("version" | "--version" | "-version" | "-v")
    ) {
        writeln!(std::io::stdout(), "ev {BUILD}")?;
        return Ok(());
    }
    if matches!(
        input.first().map(String::as_str),
        Some("help" | "--help" | "-h")
    ) {
        return Err(Error::Help);
    }
    if input.first().map(String::as_str) == Some("worker") {
        return crate::worker::run(&input[1..]);
    }
    if input.first().map(String::as_str) == Some("vm") {
        return crate::vm::run(&input[1..]);
    }
    let app = App {
        paths: Paths::find()?,
        client_id: ev_client::new_client_id().replacen("ev-view-", "ev-cli-", 1),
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
        "validate" => app.helper("ev-validate", rest, true),
        "dictate" => crate::dictate::run(rest, &app.paths),
        "ask" => app.ask(rest),
        // its exit status 1 means no, so failures take another, and only
        // a yes exits 0, help included.
        "decide" => app.judge(rest).map_err(|error| match error {
            Error::Help => Error::Usage("decide answers a question; help follows".into()),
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

/// A session found by reference, with the client that reaches it.
pub struct Located {
    pub client: Client,
    pub session: SessionInfo,
    /// The remote the session is on, as `--remote` takes it; empty for local.
    pub machine: String,
}

impl App {
    fn serve(&self, input: &[String]) -> Result<()> {
        let args = Args::plain(input, &["listen"], &["tailscale"])?;
        no_words(&args)?;
        let mut config = ev_server::Config::new(
            self.paths.state.clone(),
            self.paths.config.clone(),
            std::env::current_dir()?,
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
        let client = self.connect(args.get("remote"))?;
        let cwd = if reference.is_empty() || reference == "last" {
            self.cwd(&client, args)?
        } else {
            String::new()
        };
        let directory = (!cwd.is_empty()).then_some(cwd.as_str());
        if let Some(session) = crate::selection::select(client.list()?, reference, directory)? {
            return Ok(Located {
                client,
                session,
                machine: args.get("remote").to_owned(),
            });
        }
        if args.get("remote").is_empty() && !reference.is_empty() && reference != "last" {
            let servers: Vec<_> = ev_client::discover(&client)?
                .into_iter()
                .filter(|server| !server.local)
                .collect();
            let mut found = Vec::new();
            for (server, sessions) in crate::selection::lists(&servers) {
                if let Ok(sessions) = sessions
                    && let Some(session) = crate::selection::select(sessions, reference, None)?
                {
                    found.push(Located {
                        client: server.client,
                        session,
                        machine: server.machine,
                    });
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
            let cwd = std::env::current_dir()?;
            Ok(if path.is_empty() { cwd } else { cwd.join(path) }
                .canonicalize()?
                .to_string_lossy()
                .into_owned())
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
        let prompt = words_or_stdin(&args)?;
        if prompt.is_empty() {
            return Err(Error::Usage("ask requires a prompt".into()));
        }
        let client = self.connect(args.get("remote"))?;
        let session = self.create(&client, &args)?;
        eprintln!("ev: session {}", session.id);
        run_ask(&client, &session.id, &prompt)
    }

    /// `ev decide`: an ask whose answer is Jev's, as JSON on stdout.
    fn judge(&self, input: &[String]) -> Result<()> {
        let args = Args::parse(input, &[], &[])?;
        let question = words_or_stdin(&args)?;
        if question.is_empty() {
            return Err(Error::Usage("decide requires a question".into()));
        }
        let questions = crate::judge::questions(&question)?;
        let prompt = crate::judge::prompt(&question, &questions)?;
        let client = self.connect(args.get("remote"))?;
        let session = self.create(&client, &args)?;
        eprintln!("ev: session {}", session.id);
        let mut transcript = crate::judge::Transcript::default();
        run_turn(&client, &session.id, &prompt, |event| {
            if let Some(text) = transcript.record(event) {
                writeln!(std::io::stderr(), "{text}")?;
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
                    eprintln!("ev: {}: {error}", server.machine);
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
        let Located {
            session, machine, ..
        } = self.locate(&args, &args.words[0])?;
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
        let Located {
            client,
            session,
            machine,
        } = self.locate(&args, &args.words[0])?;
        client.claim(&session.id)?;
        client.close(
            &session.id,
            &ev_client::Close {
                keep_workspace: args.flag("keep-workspace"),
                force: args.flag("discard-workspace"),
                review: None,
            },
        )?;
        if let Some(volume) = &session.volume
            && !machine.is_empty()
        {
            // a path on another machine means nothing here.
            eprintln!(
                "ev: the session's files are in volume {} on {machine}; to bring them here: ev volumes pull {machine} {}",
                volume.handle, volume.handle
            );
        } else if let Some(volume) = &session.volume {
            // the volume outlives the session; say where its work is.
            let discarded = if session.pod.is_some() && args.flag("discard-workspace") {
                "the pod's changes were discarded; "
            } else {
                ""
            };
            eprintln!(
                "ev: {discarded}the session's files are in volume {} at {}",
                volume.handle, session.cwd
            );
            // a copied checkout's commits go back the way Git moves commits.
            for input in &volume.inputs {
                let mut copy = PathBuf::from(&session.cwd);
                if input.name != "." {
                    copy.push(&input.name);
                }
                if !input.directory.is_empty() && copy.join(".git").is_dir() {
                    eprintln!(
                        "ev: to take its commits: git -C {} fetch {} HEAD",
                        input.directory,
                        copy.display()
                    );
                }
            }
        }
        Ok(())
    }

    fn remote(&self, input: &[String]) -> Result<()> {
        let args = Args::plain(input, &["url"], &["token-stdin", "default"])?;
        let path = self.paths.state.join("remotes.json");
        let mut profiles = ev_client::remotes::Profiles::load(&path)?;
        match args
            .words
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>()
            .as_slice()
        {
            ["list"] => {
                for (name, remote) in profiles.remotes {
                    writeln!(
                        std::io::stdout(),
                        "{} {}\t{}",
                        if name == profiles.default { "*" } else { " " },
                        name,
                        remote.url
                    )?;
                }
                Ok(())
            }
            ["remove", name] => {
                profiles.remove(name)?;
                profiles.save(&path)?;
                Ok(())
            }
            ["add", name] if !args.get("url").is_empty() => {
                if !args.flag("token-stdin") {
                    return Err(Error::Usage(
                        "the server token is required; pipe it with --token-stdin".into(),
                    ));
                }
                let mut token = String::new();
                std::io::stdin().take(4097).read_to_string(&mut token)?;
                if token.len() > 4096 || token.trim().is_empty() {
                    return Err(Error::Usage(
                        "server token must contain 1 to 4096 bytes".into(),
                    ));
                }
                profiles.set(
                    name,
                    ev_client::remotes::Remote {
                        url: args.get("url").to_owned(),
                        token: token.trim().to_owned(),
                    },
                    args.flag("default"),
                )?;
                profiles.save(&path)?;
                Ok(())
            }
            _ => Err(Error::Usage(
                "remote requires add NAME --url URL --token-stdin, list, or remove NAME".into(),
            )),
        }
    }

    fn mcp(&self, input: &[String]) -> Result<()> {
        let args = Args::plain(input, &["remote", "cwd"], &["connect"])?;
        let words = args.words.iter().map(String::as_str).collect::<Vec<_>>();
        let action = *words
            .first()
            .ok_or_else(|| Error::Usage("mcp requires a command".into()))?;
        if !matches!(
            words.as_slice(),
            ["list"]
                | [
                    "show" | "remove" | "enable" | "disable" | "auth" | "logout",
                    _
                ]
                | ["add", _, _]
                | ["trust", "approve" | "reject", _, _]
        ) {
            return Err(Error::Usage("invalid mcp command arguments".into()));
        }
        if args.flag("connect") && action != "list" {
            return Err(Error::Usage("--connect requires mcp list".into()));
        }
        let cwd = if args.get("cwd").is_empty() && args.get("remote").is_empty() {
            std::env::current_dir()?.to_string_lossy().into_owned()
        } else {
            args.get("cwd").to_owned()
        };
        if let [action @ ("auth" | "logout"), name] = words.as_slice() {
            if !args.get("remote").is_empty() {
                return Err(Error::Usage("MCP auth and logout require a terminal on the execution host; do not use --remote".into()));
            }
            return self.mcp_auth(action, name, &cwd);
        }
        let client = self.connect(args.get("remote"))?;
        match words.as_slice() {
            ["list"] => writeln!(
                std::io::stdout(),
                "{}",
                client.mcp_list(&cwd, args.flag("connect"))?
            )?,
            ["show", name] => writeln!(std::io::stdout(), "{}", client.mcp_show(&cwd, name)?)?,
            ["add", name, file] => client.mcp_add(&cwd, name, file)?,
            ["remove", name] => client.mcp_remove(&cwd, name)?,
            [action @ ("enable" | "disable"), name] => {
                client.mcp_enable(&cwd, name, *action == "enable")?;
            }
            ["trust", action @ ("approve" | "reject"), name, fingerprint] => {
                client.mcp_trust(&cwd, name, fingerprint, *action == "approve")?;
            }
            _ => return Err(Error::Usage("invalid mcp command arguments".into())),
        }
        Ok(())
    }

    fn mcp_auth(&self, action: &str, name: &str, cwd: &str) -> Result<()> {
        let auth = ev_mcp::Auth {
            config: ev_mcp::Config {
                profile_dir: self.paths.config.clone(),
                workspace: cwd.into(),
            },
            environment: std::env::vars().collect(),
        };
        let cancel = std::sync::atomic::AtomicBool::new(false);
        if action == "logout" {
            return auth
                .logout(name, &cancel)
                .map_err(|error| Error::Message(error.to_string()));
        }
        let (sender, redirects) = std::sync::mpsc::sync_channel(1);
        std::thread::spawn(move || {
            use std::io::BufRead as _;
            let stdin = std::io::stdin();
            let mut reader = stdin.lock();
            loop {
                let mut line = String::new();
                match reader.by_ref().take((16 << 10) + 1).read_line(&mut line) {
                    Ok(0) | Err(_) => break,
                    Ok(_) if line.len() > 16 << 10 => break,
                    Ok(_) => {
                        if sender.send(line.trim().to_owned()).is_err() {
                            break;
                        }
                    }
                }
            }
        });
        auth.login_with_redirects(name, &cancel, |url| {
            writeln!(std::io::stdout(), "Open this URL to sign in:\n{url}\n\nIf the browser runs on another machine, paste its final redirected URL here.")?;
            Ok(())
        }, Some(&redirects)).map_err(|error| Error::Message(error.to_string()))?;
        writeln!(std::io::stdout(), "Signed in to {name}.")?;
        Ok(())
    }

    fn interactive(&self, command: &str, input: &[String]) -> Result<()> {
        let mut args = Args::parse(input, &[], &["compact"])?;
        if command == "resume" {
            reject_creation(&args, "resume")?;
        }
        let (client, session, prompt) = if command == "resume" {
            if !terminal_available() {
                return Err(Error::Message("resume needs a terminal".into()));
            }
            if args.words.len() > 1 {
                return Err(Error::Usage("resume accepts at most one session ID".into()));
            }
            let Located {
                client,
                session,
                machine,
            } = self.locate(&args, args.words.first().map_or("last", String::as_str))?;
            args.set_remote(machine);
            (client, session, String::new())
        } else {
            let mut prompt = args.words.join(" ");
            if !terminal_available() && prompt.is_empty() {
                prompt = stdin_prompt()?;
            }
            if !terminal_available() && prompt.trim().is_empty() {
                return Err(Error::Message(
                    "a terminal or a prompt is required; use ev ask in scripts".into(),
                ));
            }
            let client = self.connect(args.get("remote"))?;
            let session = self.create(&client, &args)?;
            (client, session, prompt)
        };
        if !terminal_available() {
            if prompt.trim().is_empty() {
                return Err(Error::Message(
                    "interactive sessions require a terminal or a prompt".into(),
                ));
            }
            return run_ask(&client, &session.id, &prompt);
        }
        terminal::run(self, client, session, args, prompt)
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
        self.helper("ev-view", &forwarded, replace)
    }

    fn helper(&self, name: &str, args: &[String], replace: bool) -> Result<()> {
        let executable = std::env::current_exe()?;
        let beside = executable
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .join(name);
        let path = if beside.is_file() {
            beside
        } else {
            PathBuf::from(name)
        };
        let mut command = Command::new(&path);
        command
            .args(args)
            .env("EV_STATE", &self.paths.state)
            .env("EV_HOME", &self.paths.config)
            .env("CODEX_HOME", &self.paths.codex)
            .env("EV_BIN", &executable);
        if name == "ev-view" {
            command.env_remove("EV_VIEW_EXEC");
        }
        if replace {
            if name == "ev-view" {
                command.env("EV_VIEW_EXEC", "1");
            }
            return Err(command.exec().into());
        }
        let window = name == "ev-view" && crate::view::window(args);
        if window {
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
                "cannot start {name}: {error}; install it beside ev"
            ))
        })?;
        if status.success() {
            Ok(())
        } else {
            Err(Error::Child(status.code().unwrap_or(1)))
        }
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

pub fn resolve(client: &Client, prefix: &str) -> Result<SessionInfo> {
    crate::selection::select(client.list()?, prefix, None)?
        .ok_or_else(|| Error::Message(format!("no session {prefix:?}")))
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
fn reject_creation(args: &Args, command: &str) -> Result<()> {
    if ["input", "id", "pod", "on", "image"]
        .iter()
        .any(|flag| args.has(flag))
    {
        return Err(Error::Usage(format!(
            "--input, --pod, --on, --image and --id are unsupported for ev {command}"
        )));
    }
    Ok(())
}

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

fn run_ask(client: &Client, session: &str, prompt: &str) -> Result<()> {
    run_turn(client, session, prompt, |event| {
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

/// Runs `prompt` as one input, showing `observe` each message and
/// code-mode call after it, and returns once the turn and the
/// delegations it started are done.
fn run_turn(
    client: &Client,
    session: &str,
    prompt: &str,
    mut observe: impl FnMut(&ev_protocol::Event) -> Result<()>,
) -> Result<()> {
    client.claim(session)?;
    let input = Input {
        id: ev_client::new_input_id(),
        text: prompt.to_owned(),
        mode: "queue".into(),
        ..Input::default()
    };
    let mut submitted = false;
    let mut delivery = Delivery::new(&input.id);
    let mut completed = false;
    let mut state = ev_protocol::State::default();
    let mut failed = None;
    client.follow(session, 0, |signal| {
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
            let result = match event.kind.as_str() {
                TYPE_LIVE if !submitted => {
                    submitted = true;
                    client.submit(session, &input)
                }
                ev_protocol::TYPE_CHILD_ACTIVITY => {
                    if let Some(activity) = event.child_activity {
                        eprintln!("{}", crate::terminal::child_activity(&activity));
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
                TYPE_APPROVAL | TYPE_QUESTION => unattended_response(client, session, &event),
                TYPE_DISCARD
                    if event
                        .discard
                        .as_ref()
                        .is_some_and(|discard| discard.input == input.id) =>
                {
                    failed = Some(Error::Message("the input did not run".into()));
                    return ControlFlow::Break(());
                }
                TYPE_TURN_END if owned => {
                    if let Some(end) = event.turn_end.as_ref().filter(|end| end.status != "done") {
                        failed = Some(Error::Message(format!(
                            "turn {}: {}",
                            end.status, end.error
                        )));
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
        return Ok(stdin_prompt()?.trim().to_owned());
    }
    Ok(prompt)
}

fn stdin_prompt() -> Result<String> {
    prompt_from(std::io::stdin())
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
