//! `ev share`: lets another machine reach this server through a relay.
use std::{
    io::Write as _,
    net::SocketAddr,
    sync::{Arc, Mutex, OnceLock},
    time::Duration,
};

use ev_client::Client;

use crate::{
    Error, Result,
    app::{App, terminal_available},
    args::Args,
};

const USAGE: &str = "share takes [--relay URL] [ID|PREFIX|last], or --stop alone";
const RELAY_FORM: &str = "--relay is https://HOST:PORT#PIN, as ev relay serve prints it";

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
        if args.has("relay") {
            ev_relay::parse_relay(args.get("relay"))
                .map_err(|reason| Error::Usage(format!("{RELAY_FORM}: {reason}")))?;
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

/// Runs the forwarders of links for the rest of the process.
static FORWARDS: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
/// The links this process reached, each with its local address and peer.
static LINKS: Mutex<Vec<(String, SocketAddr, Arc<ev_relay::Peer>)>> = Mutex::new(Vec::new());

/// Tells the servers behind the links that this process leaves. Without
/// it they would learn so by silence, and the other people seconds late.
pub(crate) fn close_links() {
    let peers = std::mem::take(&mut *LINKS.lock().unwrap());
    if let Some(runtime) = FORWARDS.get() {
        runtime.block_on(async {
            for (_, _, peer) in &peers {
                let _ = tokio::time::timeout(Duration::from_millis(500), peer.close()).await;
            }
        });
    }
}

impl App {
    /// A client of the server behind `text`, a link: it talks to a local
    /// port that tunnels each connection through the link's relay.
    pub(crate) fn link_client(&self, text: &str) -> Result<Client> {
        let link = ev_relay::Link::parse(text)
            .map_err(|reason| Error::Usage(format!("not a link: {reason}")))?;
        let runtime = FORWARDS.get_or_init(|| {
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(1)
                .enable_all()
                .build()
                .expect("a runtime starts")
        });
        let token = link.token();
        let relay = link.relay.clone();
        // a command connects more than once; each time is the same peer.
        let reached = LINKS
            .lock()
            .unwrap()
            .iter()
            .find(|(known, ..)| known == text)
            .map(|(_, addr, _)| *addr);
        let addr = if let Some(addr) = reached {
            addr
        } else {
            let (addr, peer) =
                runtime
                    .block_on(ev_relay::forward(link))
                    .map_err(|error| match error.kind() {
                        std::io::ErrorKind::NotFound => Error::Message(
                            "this link's server is not sharing right now (ask for a new link)"
                                .into(),
                        ),
                        std::io::ErrorKind::InvalidData => {
                            Error::Message("this link does not match the relay it names".into())
                        }
                        _ => Error::Message(format!("cannot reach the relay at {relay}: {error}")),
                    })?;
            LINKS.lock().unwrap().push((text.to_owned(), addr, peer));
            addr
        };
        Ok(Client::remote(
            &format!("http://{addr}"),
            &token,
            &self.client_id,
        )?)
    }

    /// `ev join LINK`: resumes the link's session, or starts a new one on
    /// the sharing server.
    pub fn join(&self, input: &[String]) -> Result<()> {
        let mut args = Args::promptless(input, &[], &["compact"])?;
        let [text] = args.words.as_slice() else {
            return Err(Error::Usage(
                "join takes one link: ev join LINK [flags]".into(),
            ));
        };
        let text = text.clone();
        let session = ev_relay::Link::parse(&text)
            .map_err(|reason| Error::Usage(format!("not a link: {reason}")))?
            .session;
        if !terminal_available() {
            return Err(Error::Message("join needs a terminal".into()));
        }
        args.set_remote(text);
        let command = if session.is_some() { "resume" } else { "" };
        args.words = session.into_iter().collect();
        self.run_interactive(command, args, input)
    }
}
