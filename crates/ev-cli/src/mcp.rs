//! `ev mcp`: a server's MCP configuration, and signing in on this host.
use std::io::{Read as _, Write as _};

use crate::{Error, Result, app::App, args::Args};

const USAGE: &str = "mcp accepts list [--connect], show NAME, remove NAME, enable NAME, disable NAME, auth NAME, logout NAME, add NAME FILE, or trust approve|reject NAME FINGERPRINT";

impl App {
    pub fn mcp(input: &[String]) -> Result<()> {
        let args = Args::plain(input, &["remote", "cwd"], &["connect"])?;
        let app = Self::find()?;
        let words = args.words.iter().map(String::as_str).collect::<Vec<_>>();
        let action = *words.first().ok_or_else(|| Error::Usage(USAGE.into()))?;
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
            return Err(Error::Usage(USAGE.into()));
        }
        if args.flag("connect") && action != "list" {
            return Err(Error::Usage("--connect requires mcp list".into()));
        }
        let here = || -> Result<String> {
            Ok(match args.get("cwd") {
                "" => crate::utf8_path(&std::env::current_dir()?)?,
                cwd => cwd.to_owned(),
            })
        };
        if let [action @ ("auth" | "logout"), name] = words.as_slice() {
            if !args.get("remote").is_empty() {
                return Err(Error::Usage("MCP auth and logout require a terminal on the execution host; do not use --remote".into()));
            }
            return app.mcp_auth(action, name, &here()?);
        }
        let client = app.connect(args.get("remote"))?;
        // this directory means nothing to another machine, which uses its own.
        let cwd = if app.local_client(&client) {
            here()?
        } else {
            args.get("cwd").to_owned()
        };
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
            _ => return Err(Error::Usage(USAGE.into())),
        }
        Ok(())
    }

    fn mcp_auth(&self, action: &str, name: &str, cwd: &str) -> Result<()> {
        let auth = ev_mcp::Auth {
            config: ev_mcp::Config {
                profile_dir: self.paths.config.clone(),
                workspace: cwd.into(),
            },
            environment: ev_provider::environment().collect(),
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
}
