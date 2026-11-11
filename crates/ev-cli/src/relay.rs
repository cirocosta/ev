//! `ev relay`: the rendezvous relay for servers and clients that cannot
//! reach each other.
use std::io::Write as _;

use crate::{Error, Result, args::Args};

pub fn run(input: &[String]) -> Result<()> {
    let args = Args::plain(input, &["listen"], &[])?;
    if args.words != ["serve"] {
        return Err(Error::Usage("relay requires serve [--listen ADDR]".into()));
    }
    let listen = if args.get("listen").is_empty() {
        ev_relay::DEFAULT_LISTEN
    } else {
        args.get("listen")
    };
    let listen: std::net::SocketAddr = listen
        .parse()
        .map_err(|_| Error::Usage("--listen must be an IP address and port".into()))?;
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(async {
            let listener = tokio::net::TcpListener::bind(listen)
                .await
                .map_err(|error| Error::at(listen, error))?;
            writeln!(
                std::io::stdout(),
                "ev relay: listening on http://{}",
                listener.local_addr()?
            )?;
            let mut term =
                tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
            let stop = async move {
                tokio::select! {
                    _ = tokio::signal::ctrl_c() => {}
                    _ = term.recv() => {}
                }
            };
            Ok(ev_relay::serve(listener, stop).await?)
        })
}
