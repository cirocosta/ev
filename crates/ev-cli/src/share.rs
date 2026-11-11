//! `ev share`: lets another machine reach this server through a relay.
use std::io::Write as _;

use crate::{Error, Result, app::App, args::Args};

const USAGE: &str = "share takes [--relay URL] [ID|PREFIX|last], or --stop alone";

impl App {
    pub fn share(&self, input: &[String]) -> Result<()> {
        let args = Args::plain(input, &["relay"], &["stop"])?;
        let stop = args.flag("stop");
        if args.words.len() > 1 || stop && (!args.words.is_empty() || args.has("relay")) {
            return Err(Error::Usage(USAGE.into()));
        }
        // an unset "$RELAY" must not reuse the stored one.
        if args.has("relay") && args.get("relay").is_empty() {
            return Err(Error::Usage("--relay is empty".into()));
        }
        // an unset "$ID" must not share the newest session.
        if args.words.first().is_some_and(String::is_empty) {
            return Err(Error::Usage(
                "session ID is empty; give an ID, a unique prefix, or last".into(),
            ));
        }
        let client = self.paths.local(&self.client_id, true)?;
        if stop {
            client.stop_sharing()?;
            say!("ev: stopped sharing");
            return Ok(());
        }
        // with no ID, the joiner lands in this directory's last session, if any.
        let reference = args.words.first().map_or("last", String::as_str);
        let cwd = self.cwd(&client, &args)?;
        let session = crate::selection::select(client.list()?, reference, Some(&cwd))?;
        if session.is_none() && !args.words.is_empty() {
            return Err(Error::Message(format!("no session {reference:?}")));
        }
        let relay = (!args.get("relay").is_empty()).then(|| args.get("relay"));
        let link = client.share(relay, session.as_ref().map(|s| s.id.as_str()))?;
        // the link states where its relay is, whether this call named it or not.
        let relay = ev_relay::Link::parse(&link)
            .map_err(|error| Error::Message(error.into()))?
            .relay;
        say!(
            "ev: sharing this machine's ev server through {relay}; anyone with this link can use it as you. ev share --stop ends it"
        );
        writeln!(std::io::stdout(), "ev join {link}")?;
        Ok(())
    }
}
