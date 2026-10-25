use std::fs::{self, File, OpenOptions};
use std::io::{IsTerminal, Read, Write};
use std::ops::ControlFlow;
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use ev_client::{Client, Create, Endpoint, SessionInfo, Signal};
use ev_protocol::{
    Answer, Decision, Input, TYPE_APPROVAL, TYPE_DISCARD, TYPE_LIVE, TYPE_MESSAGE, TYPE_QUESTION,
    TYPE_TURN_END,
};
use serde::{Deserialize, Serialize};

use crate::selection::single_line;
use crate::{BUILD, Error, Result, args::Args, paths::Paths, terminal};

pub fn run(input: &[String]) -> Result<()> {
    if matches!(
        input.first().map(String::as_str),
        Some("version" | "--version" | "-version" | "-v")
    ) {
        println!("ev {BUILD}");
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
    let app = App {
        paths: Paths::find()?,
        id: ev_client::new_client_id().replacen("ev-view-", "ev-cli-", 1),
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
            let client = app.paths.client(&app.id);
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
        "sessions" => app.sessions(rest),
        "projects" => app.projects(rest),
        "volumes" => app.volumes(rest),
        "machines" => app.machines(rest),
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
    pub id: String,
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
        if remote.is_empty() || remote == "local" {
            return self.paths.local(&self.id, true);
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
            let client = Client::remote(&remote.url, &remote.token, &self.id)?;
            check(&client)?;
            return Ok(client);
        }
        let local = self.paths.local(&self.id, true)?;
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
        let client = if machine.unix.is_empty() {
            Client::from_url(&machine.url, &self.id)?
        } else if machine.name.starts_with("ssh:")
            && machine.url.is_empty()
            && Path::new(&machine.unix).is_absolute()
        {
            Client::new(Endpoint::Socket(machine.unix.into()), &self.id)
        } else {
            return Err(Error::Message("invalid SSH worker endpoint".into()));
        };
        check(&client)?;
        Ok(client)
    }

    pub fn locate(&self, args: &Args, reference: &str) -> Result<(Client, SessionInfo, String)> {
        let client = self.connect(args.get("remote"))?;
        let cwd = if reference.is_empty() || reference == "last" {
            self.cwd(&client, args)?
        } else {
            String::new()
        };
        let directory = (!cwd.is_empty()).then_some(cwd.as_str());
        if let Some(session) = crate::selection::select(client.list()?, reference, directory)? {
            return Ok((client, session, args.get("remote").to_owned()));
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
        if args.has("project") || args.has("project-retry") {
            return self.create_project(client, args);
        }
        if args.has("input") || args.has("pod") || args.has("docker") {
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
        reject_project(&args, "ask")?;
        let mut prompt = args.words.join(" ");
        if prompt.is_empty() && !std::io::stdin().is_terminal() {
            stdin_prompt()?.trim().clone_into(&mut prompt);
        }
        if prompt.is_empty() {
            return Err(Error::Usage("ask requires a prompt".into()));
        }
        let client = self.connect(args.get("remote"))?;
        let session = self.create(&client, &args)?;
        eprintln!("ev: session {}", session.id);
        run_ask(&client, &session.id, &prompt)
    }

    fn sessions(&self, input: &[String]) -> Result<()> {
        let args = Args::parse(input, &["status"], &["top-level"])?;
        no_words(&args)?;
        if ["input", "id", "pod", "docker", "image"]
            .iter()
            .any(|flag| args.has(flag))
        {
            return Err(Error::Usage(
                "--input, --pod, --docker, --image and --id create sessions; ev sessions only lists them"
                    .into(),
            ));
        }
        if args.has("base") || args.has("project-retry") {
            return Err(Error::Usage(
                "sessions accepts --project as a filter only".into(),
            ));
        }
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
        let project = if args.get("project").is_empty() {
            None
        } else {
            Some(
                client
                    .projects()?
                    .into_iter()
                    .find(|project| project.alias == args.get("project"))
                    .ok_or_else(|| Error::Message("unknown project".into()))?
                    .repository_key,
            )
        };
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
        println!("ID\tMACHINE\tPARENT\tSTATUS\tUPDATED\tDIRECTORY\tTITLE");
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
                    || project.as_ref().is_some_and(|repo| repo != &session.repo)
                {
                    continue;
                }
                // a guest session runs on its machine's cluster or Docker
                // context.
                let context = session
                    .pod
                    .as_ref()
                    .map(|pod| &pod.context)
                    .or(session.container.as_ref().map(|c| &c.context));
                let machine = context.map_or_else(
                    || server.machine.clone(),
                    |context| format!("{}/{context}", server.machine),
                );
                println!(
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
                );
            }
        }
        Ok(())
    }

    fn projects(&self, input: &[String]) -> Result<()> {
        let args = Args::parse(input, &[], &[])?;
        reject_project(&args, "projects")?;
        if !matches!(args.words.as_slice(), [] | [_, _])
            || args.words.first().is_some_and(|word| word != "show")
        {
            return Err(Error::Usage(
                "projects accepts no arguments or show ALIAS".into(),
            ));
        }
        let mut projects = self.connect(args.get("remote"))?.projects()?;
        projects.sort_by(|left, right| left.alias.cmp(&right.alias));
        let selected = args.words.get(1);
        let mut found = false;
        for project in projects
            .into_iter()
            .filter(|project| selected.is_none_or(|alias| alias == &project.alias))
        {
            println!(
                "{}\t{}\t{}\t{}",
                project.alias, project.repository, project.base_branch, project.repository_key
            );
            found = true;
        }
        if selected.is_some() && !found {
            return Err(Error::Message("unknown project".into()));
        }
        Ok(())
    }

    fn machines(&self, input: &[String]) -> Result<()> {
        let args = Args::plain(input, &[], &[])?;
        no_words(&args)?;
        let local = self.paths.local(&self.id, true)?;
        for machine in local.refresh_machines()? {
            println!(
                "{}\t{}\t{}\t{}",
                machine.name,
                machine.os,
                machine.build,
                if machine.url.is_empty() {
                    &machine.unix
                } else {
                    &machine.url
                }
            );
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
        let args = Args::parse(input, &[], &["keep-workspace", "discard-workspace"])?;
        if args.words.len() != 1 || args.flag("keep-workspace") && args.flag("discard-workspace") {
            return Err(Error::Usage(
                "close requires one session ID and one workspace disposition".into(),
            ));
        }
        let (client, session, machine) = self.locate(&args, &args.words[0])?;
        client.claim(&session.id)?;
        client.archive(
            &session.id,
            args.flag("keep-workspace"),
            args.flag("discard-workspace"),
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
            let guest = match (&session.pod, &session.container) {
                (Some(_), _) => Some("pod"),
                (None, Some(_)) => Some("container"),
                (None, None) => None,
            };
            let discarded = match guest {
                Some(noun) if args.flag("discard-workspace") => {
                    format!("the {noun}'s changes were discarded; ")
                }
                _ => String::new(),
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
                    println!(
                        "{} {}\t{}",
                        if name == profiles.default { "*" } else { " " },
                        name,
                        remote.url
                    );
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
        let mutation = match words.as_slice() {
            ["list"] => {
                println!("{}", client.mcp_list(&cwd, args.flag("connect"))?);
                return Ok(());
            }
            ["show", name] => {
                println!("{}", client.mcp_show(&cwd, name)?);
                return Ok(());
            }
            ["add", name, file] => ev_client::MCPMutation {
                action: "add".into(),
                name: (*name).into(),
                file: (*file).into(),
                ..Default::default()
            },
            [action @ ("remove" | "enable" | "disable"), name] => ev_client::MCPMutation {
                action: (*action).into(),
                name: (*name).into(),
                ..Default::default()
            },
            ["trust", action @ ("approve" | "reject"), name, fingerprint] => {
                ev_client::MCPMutation {
                    action: (*action).into(),
                    name: (*name).into(),
                    fingerprint: (*fingerprint).into(),
                    ..Default::default()
                }
            }
            _ => return Err(Error::Usage("invalid mcp command arguments".into())),
        };
        client.mcp_mutate(&cwd, &mutation)?;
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
            println!("Open this URL to sign in:\n{url}\n\nIf the browser runs on another machine, paste its final redirected URL here.");
            Ok(())
        }, Some(&redirects)).map_err(|error| Error::Message(error.to_string()))?;
        println!("Signed in to {name}.");
        Ok(())
    }

    fn interactive(&self, command: &str, input: &[String]) -> Result<()> {
        let mut args = Args::parse(input, &[], &[])?;
        if command == "resume" {
            reject_project(&args, "resume")?;
        }
        if !std::io::stdin().is_terminal() && (args.has("project") || args.has("project-retry")) {
            return Err(Error::Usage(
                "project creation requires an interactive terminal".into(),
            ));
        }
        let (client, session, prompt) = if command == "resume" {
            if !terminal_available() {
                return Err(Error::Usage("ev resume needs a terminal".into()));
            }
            if args.words.len() > 1 {
                return Err(Error::Usage("resume accepts at most one session ID".into()));
            }
            let (client, session, machine) =
                self.locate(&args, args.words.first().map_or("last", String::as_str))?;
            args.set_remote(machine);
            (client, session, String::new())
        } else {
            let mut prompt = args.words.join(" ");
            if !terminal_available() && prompt.is_empty() {
                prompt = stdin_prompt()?;
            }
            if !terminal_available() && prompt.trim().is_empty() {
                return Err(Error::Usage(
                    "ev needs a terminal or a prompt; use ev ask in scripts".into(),
                ));
            }
            let client = self.connect(args.get("remote"))?;
            let session = self.create(&client, &args)?;
            (client, session, prompt)
        };
        if !terminal_available() {
            if prompt.trim().is_empty() {
                return Err(Error::Usage(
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
            let client = self.paths.local(&self.id, !replace)?;
            if let Some(directory) = launch {
                let session = crate::view::session(&client, &directory, self.environment(&client))?;
                println!("ev session {} on local | {}", session.id, session.cwd);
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
        if replace {
            return Err(command.exec().into());
        }
        let window = name == "ev-view"
            && args
                .first()
                .is_none_or(|word| !["sessions", "dump", "perf"].contains(&word.as_str()));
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

    fn create_project(&self, client: &Client, args: &Args) -> Result<SessionInfo> {
        let root = self.paths.state.join("project-requests");
        fs::create_dir_all(&root)?;
        let identity = endpoint_identity(client.endpoint());
        let request = if args.get("project-retry").is_empty() {
            let project = client
                .projects()?
                .into_iter()
                .find(|project| project.alias == args.get("project"))
                .ok_or_else(|| Error::Message("unknown project".into()))?;
            let mut request = client.project_request(&project)?;
            project_settings(client, args, &mut request)?;
            let saved = SavedProject {
                endpoint: identity.clone(),
                remote: args.get("remote").to_owned(),
                request: request.clone(),
            };
            let mut file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(root.join(format!("{}.json", request.id)))?;
            file.write_all(&serde_json::to_vec(&saved)?)?;
            file.sync_all()?;
            File::open(&root)?.sync_all()?;
            File::open(&self.paths.state)?.sync_all()?;
            request
        } else {
            let id = args.get("project-retry");
            if !valid_id(id) {
                return Err(Error::Usage("invalid project retry ID".into()));
            }
            let file = File::from(
                rustix::fs::open(
                    root.join(format!("{id}.json")),
                    rustix::fs::OFlags::RDONLY
                        | rustix::fs::OFlags::NOFOLLOW
                        | rustix::fs::OFlags::NONBLOCK,
                    rustix::fs::Mode::empty(),
                )
                .map_err(std::io::Error::from)?,
            );
            if !file.metadata()?.is_file() || file.metadata()?.len() > 64 << 10 {
                return Err(Error::Message("invalid saved project request file".into()));
            }
            let saved: SavedProject = serde_json::from_reader(file.take((64 << 10) + 1))?;
            if saved.endpoint != identity
                || saved.remote != args.get("remote")
                || saved.request.id != id
            {
                return Err(Error::Message(
                    "project retry requires original endpoint, remote and request ID".into(),
                ));
            }
            saved.request
        };
        eprintln!(
            "ev: project request {}; retry with --project-retry {}",
            request.id, request.id
        );
        Ok(client.create_project(&request, |progress| {
            if let Some(message) = progress {
                eprintln!("ev: {message}");
            }
            ControlFlow::Continue(())
        })?)
    }
}

fn project_settings(
    client: &Client,
    args: &Args,
    request: &mut ev_client::ProjectCreate,
) -> Result<()> {
    if args.has("base") {
        request.base = Some(args.get("base").to_owned());
    }
    session_settings(client, args, &mut request.settings)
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

#[derive(Serialize, Deserialize)]
struct SavedProject {
    endpoint: String,
    remote: String,
    request: ev_client::ProjectCreate,
}

fn endpoint_identity(endpoint: &Endpoint) -> String {
    match endpoint {
        Endpoint::Socket(path) => format!("unix:{}", path.display()),
        Endpoint::Tcp(address) => format!("http://{address}"),
        Endpoint::Remote { url, .. } => url.clone(),
    }
}

pub(crate) fn valid_id(id: &str) -> bool {
    id.len() == 32
        && id
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

pub fn resolve(client: &Client, prefix: &str) -> Result<SessionInfo> {
    crate::selection::select(client.list()?, prefix, None)?
        .ok_or_else(|| Error::Message(format!("no session {prefix:?}")))
}

fn check(client: &Client) -> Result<()> {
    let info = client.info()?;
    if info.api != 7 {
        return Err(Error::Message(format!(
            "server API {} is incompatible with API 7",
            info.api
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
fn reject_project(args: &Args, command: &str) -> Result<()> {
    if command != "ask"
        && ["input", "id", "pod", "docker", "image"]
            .iter()
            .any(|flag| args.has(flag))
    {
        return Err(Error::Usage(format!(
            "--input, --pod, --docker, --image and --id are unsupported for ev {command}"
        )));
    }
    if args.has("project") || args.has("project-retry") || args.has("base") {
        Err(Error::Usage(format!(
            "project creation flags are unsupported for ev {command}"
        )))
    } else {
        Ok(())
    }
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
                    reason: "ev ask cannot ask for approval".into(),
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
    client.claim(session)?;
    let input = Input {
        id: ev_client::new_input_id(),
        text: prompt.to_owned(),
        mode: "queue".into(),
        ..Input::default()
    };
    let mut submitted = false;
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
                TYPE_MESSAGE if submitted => {
                    if let Some(message) = event.message.as_ref().filter(|message| {
                        message.role == "assistant"
                            && message.tool_calls.is_empty()
                            && !message.text.is_empty()
                    }) {
                        println!("{}", terminal::unmark(&message.text, &message.marks).trim());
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
                TYPE_TURN_END if submitted => {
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
