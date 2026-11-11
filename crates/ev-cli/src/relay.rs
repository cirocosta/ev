//! `ev relay`: the meeting point and fallback for servers and clients that
//! cannot reach each other directly.
use std::{
    io::Write as _,
    net::{IpAddr, SocketAddr, UdpSocket},
    os::unix::fs::{DirBuilderExt as _, OpenOptionsExt as _},
    path::Path,
};

use ev_relay::Identity;

use crate::{Error, Result, args::Args, paths::Paths};

const FILE: &str = "relay.pem";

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
    let listen: SocketAddr = listen
        .parse()
        .map_err(|_| Error::Usage("--listen must be an IP address and port".into()))?;
    let identity = identity(&Paths::find()?.state)?;
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(async {
            let relay = ev_relay::serve_relay(listen, &identity)
                .await
                .map_err(|error| Error::at(listen, error))?;
            let bound = relay.addr();
            let host = if bound.ip().is_unspecified() {
                primary_address()
            } else {
                bound.ip().to_string()
            };
            let host = if host.contains(':') {
                format!("[{host}]")
            } else {
                host
            };
            let url = ev_relay::relay_url(&format!("{host}:{}", bound.port()), &identity.pin());
            writeln!(std::io::stdout(), "ev share --relay {url}")?;
            say!(
                "ev: relay is up; open TCP and UDP port {} to the machines that use it",
                bound.port()
            );
            let mut term =
                tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
            tokio::select! {
                _ = tokio::signal::ctrl_c() => {}
                _ = term.recv() => {}
            }
            relay.shutdown().await;
            Ok(())
        })
}

/// The certificate the relay is pinned by, kept in the state directory so a
/// restart keeps the pin that links carry.
fn identity(state: &Path) -> Result<Identity> {
    let path = state.join(FILE);
    match std::fs::read_to_string(&path) {
        Ok(pem) => {
            return Identity::from_pem(&pem).map_err(|error| Error::at(path.display(), error));
        }
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
            return Err(Error::at(path.display(), error));
        }
        Err(_) => {}
    }
    let identity = Identity::generate()?;
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(state)?;
    let temporary = state.join(format!("{FILE}.tmp"));
    let _ = std::fs::remove_file(&temporary);
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&temporary)?;
    file.write_all(identity.to_pem().as_bytes())?;
    file.sync_all()?;
    std::fs::rename(temporary, path)?;
    Ok(identity)
}

/// The address this machine reaches the internet from. Connecting a UDP
/// socket only picks a route, so no packet leaves, to an address reserved
/// for documentation. Without a route, the machine's name.
fn primary_address() -> String {
    let route = || -> std::io::Result<IpAddr> {
        let socket = UdpSocket::bind("0.0.0.0:0")?;
        socket.connect("192.0.2.1:9")?;
        Ok(socket.local_addr()?.ip())
    };
    route().map_or_else(
        |_| {
            let name = std::process::Command::new("hostname").output();
            name.ok()
                .map(|out| String::from_utf8_lossy(&out.stdout).trim().to_owned())
                .filter(|name| !name.is_empty())
                .unwrap_or_else(|| "localhost".into())
        },
        |ip| ip.to_string(),
    )
}
