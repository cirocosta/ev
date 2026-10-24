mod backend;
mod recovery;
mod runtime;
mod workloads;
use backend::{Lab, Result};
use ev_cow_lab::{evidence, validate_gate};
use std::path::PathBuf;

pub async fn run() -> Result<()> {
    let case = std::env::args().nth(1).ok_or("supply a case name")?;
    let root =
        PathBuf::from(std::env::var("EV_COW_ROOT").map_err(|_| "set EV_COW_ROOT explicitly")?);
    validate_gate(
        std::env::var("EV_COW_EXPERIMENT").ok().as_deref(),
        &root,
        nix::unistd::geteuid().is_root(),
    )?;
    if case == "actor" {
        return recovery::actor().await;
    }
    let mut lab = Lab::new(&root).await?;
    evidence(
        "COW_CASE",
        &serde_json::json!({"case":case,"root":lab.root,"namespace":lab.api.ns,"pid":std::process::id()}),
    );
    // no implicit cleanup on error: retain backing, stop only the directly owned daemon.
    match case.as_str() {
        "fundamentals" => workloads::fundamentals(&mut lab).await?,
        "crashes" => recovery::crashes(&mut lab).await?,
        "daemon_restart" => recovery::restart(&mut lab).await?,
        "runtime_roots" => runtime::roots(&mut lab).await?,
        "file_apis" => workloads::file_apis(&mut lab).await?,
        "creation" => workloads::creation(&mut lab).await?,
        "parallel_retention" => workloads::parallel(&mut lab).await?,
        "rust_builds" => workloads::builds(&mut lab).await?,
        _ => return Err(format!("unknown case {case}").into()),
    }
    lab.cleanup().await?;
    evidence("COW_PASS", &serde_json::json!({"case":case}));
    Ok(())
}
