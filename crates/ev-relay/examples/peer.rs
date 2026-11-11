//! Experiments with `Peer`: `peer relay --listen ADDR [--cert-dir DIR | --plain]`,
//! `peer serve --relay URL [--pin PIN]`, and
//! `peer connect --relay URL [--pin PIN] --id HEX [--seconds N]`.
use std::{
    env, fs,
    time::{Duration, Instant},
};

use data_encoding::HEXLOWER;
use ev_relay::{Identity, Peer, serve_relay};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    time::{sleep, timeout},
};

type Result<T = ()> = std::result::Result<T, Box<dyn std::error::Error>>;

fn flag(args: &[String], name: &str) -> Option<String> {
    let at = args.iter().position(|a| a == name)?;
    args.get(at + 1).cloned()
}

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1000.0
}

async fn report(peer: &Peer) {
    println!(
        "public address seen by the relay: {:?}",
        peer.public_addr().await
    );
}

#[tokio::main]
async fn main() -> Result {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .init();
    let args: Vec<String> = env::args().skip(1).collect();
    let need = |name: &str| flag(&args, name).ok_or(format!("missing {name}"));
    match args.first().map(String::as_str) {
        Some("relay") => {
            let listen = need("--listen")?.parse()?;
            // the certificate is kept in DIR so a restart keeps the pin.
            let path = format!(
                "{}/relay.pem",
                flag(&args, "--cert-dir").unwrap_or(".".into())
            );
            let identity = match fs::read_to_string(&path).map(|p| Identity::from_pem(&p)) {
                _ if args.contains(&"--plain".into()) => None,
                Ok(identity) => Some(identity?),
                Err(_) => {
                    let identity = Identity::generate()?;
                    fs::write(&path, identity.to_pem())?;
                    Some(identity)
                }
            };
            let relay = serve_relay(listen, identity.as_ref()).await?;
            let scheme = if identity.is_some() { "https" } else { "http" };
            println!("relay {scheme}://{}", relay.addr());
            println!(
                "pin {}",
                identity.as_ref().map_or("none", |i| i.fingerprint())
            );
            sleep(Duration::MAX).await;
        }
        Some("serve") => {
            let pin = flag(&args, "--pin");
            let mut peer = Peer::bind(&need("--relay")?, pin.as_deref(), None).await?;
            println!("id {}", HEXLOWER.encode(&peer.id()));
            report(&peer).await;
            while let Ok(stream) = peer.accept().await {
                tokio::spawn(async move {
                    let (mut r, mut w) = tokio::io::split(stream);
                    let _ = tokio::io::copy(&mut r, &mut w).await;
                    let _ = w.shutdown().await;
                });
            }
        }
        Some("connect") => {
            let pin = flag(&args, "--pin");
            let id: [u8; 32] = HEXLOWER
                .decode(need("--id")?.as_bytes())?
                .try_into()
                .map_err(|_| "bad id")?;
            let seconds: u64 = flag(&args, "--seconds").map_or(Ok(30), |s| s.parse())?;
            let peer = Peer::bind(&need("--relay")?, pin.as_deref(), None).await?;
            report(&peer).await;
            let started = Instant::now();
            let conn = peer.connect(id).await?;
            println!("connect took {:.0} ms", ms(started.elapsed()));
            // print each change of path, with the time since connect began.
            let watch = conn.clone();
            tokio::spawn(async move {
                let mut was = None;
                loop {
                    let now = watch.is_direct();
                    if was != Some(now) {
                        let path = if now { "direct" } else { "relayed" };
                        println!("path became {path} at {:.0} ms", ms(started.elapsed()));
                        was = Some(now);
                    }
                    sleep(Duration::from_millis(20)).await;
                }
            });
            for n in 0..seconds {
                let sent = Instant::now();
                let ping = async {
                    let mut s = conn.open().await?;
                    s.write_all(format!("ping {n}").as_bytes()).await?;
                    s.shutdown().await?;
                    let mut got = Vec::new();
                    s.read_to_end(&mut got).await?;
                    std::io::Result::Ok(())
                };
                let path = if conn.is_direct() {
                    "direct"
                } else {
                    "relayed"
                };
                match timeout(Duration::from_secs(5), ping).await {
                    Ok(Ok(())) => println!("t={n:>3}s rtt {:7.1} ms {path}", ms(sent.elapsed())),
                    Ok(Err(e)) => println!("t={n:>3}s ping failed: {e}"),
                    Err(_) => println!("t={n:>3}s ping timed out"),
                }
                sleep(Duration::from_secs(1).saturating_sub(sent.elapsed())).await;
            }
            println!("direct at end: {}", conn.is_direct());
        }
        _ => return Err("usage: peer relay|serve|connect ...".into()),
    }
    Ok(())
}
