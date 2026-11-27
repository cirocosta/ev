//! `ev remote`: the saved profiles of servers to connect to.
use std::io::{Read as _, Write as _};

use crate::{Error, Result, app::App, args::Args};

impl App {
    pub fn remote(input: &[String]) -> Result<()> {
        let args = Args::plain(input, &["url"], &["token-stdin", "default"])?;
        let app = Self::find()?;
        let path = app.paths.state.join("remotes.json");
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
}
