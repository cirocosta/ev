//! local VM lifecycle and guest-server setup; never fall back to host execution.
use crate::{Error, Result};
use std::path::Path;

#[cfg(not(target_os = "linux"))]
pub fn run(_input: &[String]) -> Result<()> {
    Err(Error::Message("native VMs require Linux and KVM".into()))
}

pub fn client(root: &Path, id: &str) -> Result<ev_client::Client> {
    #[cfg(target_os = "linux")]
    {
        ev_vm::Manager::read(root).map_err(|e| Error::Message(e.to_string()))?;
        Ok(ev_client::Client::new(
            ev_client::Endpoint::Socket(root.canonicalize()?.join("client.sock")),
            id,
        ))
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (root, id);
        Err(Error::Message("native VMs require Linux and KVM".into()))
    }
}

#[cfg(target_os = "linux")]
pub fn run(input: &[String]) -> Result<()> {
    use crate::args::Args;
    use std::io::{Write as _, stdout};
    if input
        .first()
        .is_some_and(|arg| matches!(arg.as_str(), "--help" | "-h"))
    {
        return Err(Error::Help);
    }
    let (command, rest) = input.split_first().ok_or_else(|| {
        Error::Usage(
            "vm requires doctor, up, run, status, shutdown, stop, or recover; see docs/microvms.md"
                .into(),
        )
    })?;
    match command.as_str() {
        "doctor" => {
            crate::app::no_words(&Args::plain(rest, &[], &[])?)?;
            ev_vm::doctor().map_err(|e| Error::Message(e.to_string()))?;
            writeln!(
                stdout(),
                "KVM device accessible; guest preparation tools available. Firecracker validates KVM compatibility on boot."
            )?;
            return Ok(());
        }
        "guest-bridge" => {
            crate::app::no_words(&Args::plain(rest, &[], &[])?)?;
            return runtime()?
                .block_on(ev_vm::proxy::guest(Path::new("/data/state/ev.sock")))
                .map_err(|e| Error::Message(e.to_string()));
        }
        "up" | "run" | "status" | "shutdown" | "stop" | "recover" => {}
        _ => return Err(Error::Usage(format!("unknown vm command {command:?}"))),
    }
    let values: &[&str] = match command.as_str() {
        "run" => &["state", "config"],
        "up" => &["state", "cache"],
        _ => &["state"],
    };
    let args = Args::plain(rest, values, &[])?;
    crate::app::no_words(&args)?;
    if args.get("state").is_empty() {
        return Err(Error::Usage("vm requires --state DIR".into()));
    }
    let root = Path::new(args.get("state"));
    let result = match command.as_str() {
        "status" => ev_vm::Manager::read(root),
        "recover" => ev_vm::Manager::open(root).and_then(|manager| manager.recover()),
        "shutdown" | "stop" => {
            let graceful = command == "shutdown";
            if graceful {
                ev_vm::shutdown(root)
            } else {
                ev_vm::stop(root)
            }
            .map_err(|e| Error::Message(e.to_string()))?;
            writeln!(
                stdout(),
                "{} requested; inspect status for the eventual outcome",
                if graceful {
                    "guest shutdown"
                } else {
                    "forced VMM termination"
                }
            )?;
            return Ok(());
        }
        "run" | "up" => {
            let config = if command == "run" {
                if args.get("config").is_empty() {
                    return Err(Error::Usage("vm run requires --config FILE".into()));
                }
                Some(read_config(args.get("config"))?)
            } else {
                None
            };
            let cache = if args.get("cache").is_empty() {
                std::env::var_os("XDG_CACHE_HOME")
                    .map(std::path::PathBuf::from)
                    .or_else(|| {
                        std::env::var_os("HOME").map(|home| Path::new(&home).join(".cache"))
                    })
                    .unwrap_or_else(|| root.join("cache"))
                    .join("ev/microvm/v1")
            } else {
                args.get("cache").into()
            };
            runtime()?.block_on(supervise(root, config, cache))
        }
        _ => unreachable!(),
    }
    .map_err(|e| Error::Message(e.to_string()))?;
    // main takes a broken pipe as success, which must not hide a failed VMM.
    let printed = writeln!(stdout(), "{}", serde_json::to_string_pretty(&result)?);
    if matches!(command.as_str(), "run" | "up") && result.exit_code != Some(0) {
        return Err(Error::Message(
            "VMM did not exit successfully; inspect retained state and logs".into(),
        ));
    }
    Ok(printed?)
}

/// A VM configuration file; both a missing file and malformed JSON name it.
#[cfg(target_os = "linux")]
fn read_config<T: serde::de::DeserializeOwned>(path: &str) -> Result<T> {
    let file = std::fs::File::open(path).map_err(|error| Error::at(path, error))?;
    serde_json::from_reader(file).map_err(|error| Error::at(path, error))
}

#[cfg(target_os = "linux")]
fn runtime() -> Result<tokio::runtime::Runtime> {
    Ok(tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?)
}

#[cfg(target_os = "linux")]
async fn supervise(
    root: &Path,
    config: Option<ev_vm::Config>,
    cache: std::path::PathBuf,
) -> ev_vm::Result<ev_vm::Record> {
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };
    let manager = Arc::new(ev_vm::Manager::open(root)?);
    let generation = manager.next_generation()?;
    let root = root.canonicalize()?;
    let cancelled = Arc::new(AtomicBool::new(false));
    let stop = tokio_util::sync::CancellationToken::new();
    let stopped = stop.clone();
    let cancelling = Arc::clone(&cancelled);
    let mut work = tokio::spawn(async move {
        managed(
            manager, root, generation, config, cache, cancelling, stopped,
        )
        .await
    });
    tokio::select! {
        result = &mut work => result?,
        signal = tokio::signal::ctrl_c() => {
            cancelled.store(true, Ordering::Relaxed);
            stop.cancel();
            let result = work.await?;
            signal?;
            result
        }
    }
}

#[cfg(target_os = "linux")]
async fn managed(
    manager: std::sync::Arc<ev_vm::Manager>,
    root: std::path::PathBuf,
    generation: u64,
    config: Option<ev_vm::Config>,
    cache: std::path::PathBuf,
    cancelled: std::sync::Arc<std::sync::atomic::AtomicBool>,
    stop: tokio_util::sync::CancellationToken,
) -> ev_vm::Result<ev_vm::Record> {
    use std::sync::{Arc, atomic::Ordering};
    let guest = config.is_none();
    let config = if let Some(config) = config {
        config
    } else {
        let owner = Arc::clone(&manager);
        let cancel = Arc::clone(&cancelled);
        let executable = std::env::current_exe()?.canonicalize()?;
        tokio::task::spawn_blocking(move || {
            owner.prepare_guest(&cache, &executable, &|| cancel.load(Ordering::Relaxed))
        })
        .await??
    };
    let mut proxy = if guest {
        let path = root.join("client.sock");
        match std::fs::remove_file(&path) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
        let listener = tokio::net::UnixListener::bind(&path)?;
        let vsock = ev_vm::vsock_socket(&root, generation);
        let stopping = stop.clone();
        Some(tokio::spawn(async move {
            ev_vm::proxy::host(listener, &vsock, stopping).await
        }))
    } else {
        None
    };
    let owner = Arc::clone(&manager);
    let cancel = Arc::clone(&cancelled);
    let mut running =
        tokio::task::spawn_blocking(move || owner.run(&config, &|| cancel.load(Ordering::Relaxed)));
    let readiness = if guest {
        let client = ev_client::Client::new(
            ev_client::Endpoint::Socket(root.join("client.sock")),
            "ev-vm-readiness",
        );
        tokio::select! {
            result = &mut running => {
                stop.cancel();
                if let Some(proxy) = proxy { proxy.await??; }
                result??;
                return Err("guest exited before its ev server became ready; inspect VMM log".into());
            }
            ready = ready(client, stop.clone(), &root) => ready,
        }
    } else {
        Ok(())
    };
    if readiness.is_err() {
        cancelled.store(true, Ordering::Relaxed);
    }
    let mut proxy_failed = false;
    let result = if let Some(proxy) = proxy.as_mut() {
        tokio::select! {
            result = &mut running => result,
            _ = proxy => {
                proxy_failed = true;
                cancelled.store(true, Ordering::Relaxed);
                running.await
            }
        }
    } else {
        running.await
    };
    stop.cancel();
    if !proxy_failed && let Some(proxy) = proxy {
        proxy.await??;
    }
    // keep the Manager lease until listener and all relays are gone.
    if guest {
        let _ = std::fs::remove_file(root.join("client.sock"));
    }
    readiness?;
    if proxy_failed {
        return Err("guest transport stopped unexpectedly; owned VMM terminated".into());
    }
    let record = result??;
    if guest && record.exit_code == Some(0) && !shutdown_reported(&root, generation)? {
        return Err(
            "guest exited without a synchronized shutdown report; inspect its VMM log".into(),
        );
    }
    Ok(record)
}

#[cfg(target_os = "linux")]
fn shutdown_reported(root: &Path, generation: u64) -> std::io::Result<bool> {
    use std::io::{Read, Seek};
    let mut file = std::fs::File::open(root.join(format!("vmm-{generation}.log")))?;
    let offset = file.metadata()?.len().saturating_sub(64 * 1024);
    file.seek(std::io::SeekFrom::Start(offset))?;
    let mut tail = Vec::new();
    file.take(64 * 1024).read_to_end(&mut tail)?;
    Ok(tail
        .windows(b"EV_GUEST_SHUTDOWN_SYNCED".len())
        .any(|part| part == b"EV_GUEST_SHUTDOWN_SYNCED"))
}

#[cfg(target_os = "linux")]
async fn ready(
    client: ev_client::Client,
    stop: tokio_util::sync::CancellationToken,
    root: &Path,
) -> ev_vm::Result<()> {
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(60);
    loop {
        let probe = client.clone();
        let result = tokio::task::spawn_blocking(move || {
            probe.info_with_timeout(std::time::Duration::from_secs(2))
        })
        .await?;
        if let Ok(info) = result {
            if info.api != ev_protocol::API {
                return Err(format!(
                    "guest speaks API {}, expected {}",
                    info.api,
                    ev_protocol::API
                )
                .into());
            }
            say!(
                "ev vm: guest ready (API {}, build {})",
                info.api,
                crate::selection::single_line(&info.build)
            );
            say!(
                "ev vm: connect with --remote {} --cwd /work; no host credentials or network were inherited",
                ev_remote::ssh::shell_quote(&format!(
                    "vm:{}",
                    crate::selection::single_line(&root.display().to_string())
                ))
            );
            return Ok(());
        }
        if tokio::time::Instant::now() >= deadline {
            return Err("guest ev readiness timed out; inspect retained VMM log".into());
        }
        tokio::select! { () = stop.cancelled() => return Err("guest startup cancelled".into()), () = tokio::time::sleep(std::time::Duration::from_millis(200)) => {} }
    }
}
