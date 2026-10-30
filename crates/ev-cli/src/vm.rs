//! Local, explicit experimental VM lifecycle; no server or guest trust forwarding.
use crate::{Error, Result};

#[cfg(not(target_os = "linux"))]
pub fn run(_input: &[String]) -> Result<()> {
    Err(Error::Message("native VMs require Linux and KVM".into()))
}

#[cfg(target_os = "linux")]
pub fn run(input: &[String]) -> Result<()> {
    use crate::args::Args;
    use std::path::Path;
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };
    if input
        .first()
        .is_some_and(|arg| matches!(arg.as_str(), "--help" | "-h"))
    {
        return Err(Error::Help);
    }
    let (command, rest) = input.split_first().ok_or_else(|| {
        Error::Usage("vm requires run, status, stop, or recover; see docs/microvms.md".into())
    })?;
    if !matches!(command.as_str(), "run" | "status" | "stop" | "recover") {
        return Err(Error::Usage(format!("unknown vm command {command:?}")));
    }
    let values: &[&str] = if command == "run" {
        &["state", "config"]
    } else {
        &["state"]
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
        "stop" => {
            ev_vm::stop(root).map_err(|e| Error::Message(e.to_string()))?;
            println!("VMM termination requested; inspect status or recover if its supervisor exited");
            return Ok(());
        }
        "run" => {
            if args.get("config").is_empty() {
                return Err(Error::Usage("vm run requires --config FILE".into()));
            }
            let config: ev_vm::Config = serde_json::from_reader(std::fs::File::open(args.get("config"))?)?;
            let manager = ev_vm::Manager::open(root).map_err(|e| Error::Message(e.to_string()))?;
            let cancelled = Arc::new(AtomicBool::new(false));
            let stopping = Arc::clone(&cancelled);
            tokio::runtime::Builder::new_current_thread().enable_all().build()?.block_on(async move {
                let mut work = tokio::task::spawn_blocking(move || manager.run(&config, &|| cancelled.load(Ordering::Relaxed)));
                tokio::select! {
                    result = &mut work => result.map_err(|e| -> Box<dyn std::error::Error + Send + Sync> { Box::new(e) })?,
                    signal = tokio::signal::ctrl_c() => {
                        stopping.store(true, Ordering::Relaxed);
                        // always join the supervisor even when signal registration fails.
                        let result = work.await.map_err(|e| -> Box<dyn std::error::Error + Send + Sync> { Box::new(e) })?;
                        signal?;
                        result
                    }
                }
            })
        }
        _ => unreachable!(),
    }.map_err(|error| Error::Message(error.to_string()))?;
    println!("{}", serde_json::to_string_pretty(&result)?);
    if command == "run" && result.exit_code != Some(0) {
        return Err(Error::Message("VMM did not exit successfully; retained state and logs are not a clean guest shutdown proof".into()));
    }
    Ok(())
}
