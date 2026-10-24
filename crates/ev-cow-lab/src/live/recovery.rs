use super::backend::{Api, Lab, Mounted, Result, assert_file, require, sync_tree};
use containerd_client::services::v1::{self as v, snapshots::Kind};
use ev_cow_lab::{CRASH_PHASES, evidence};
use std::{fs, path::PathBuf, time::Instant};
use tokio::process::Command;

fn stop(at: &str, phase: &str) {
    if phase == at {
        std::process::exit(73);
    }
}

pub async fn actor() -> Result<()> {
    let phase = std::env::var("EV_COW_ACTOR_PHASE")?;
    require(
        CRASH_PHASES.contains(&phase.as_str()),
        "unknown actor cutpoint",
    )?;
    let socket = PathBuf::from(std::env::var("EV_COW_ACTOR_SOCKET")?);
    let root = PathBuf::from(std::env::var("EV_COW_ACTOR_ROOT")?);
    require(
        socket == root.join("daemon.sock"),
        "actor socket not under supplied fixture",
    )?;
    let ns = std::env::var("EV_COW_ACTOR_NAMESPACE")?;
    let mut api = Api::connect(&socket, &ns, "experiment").await?;
    let path = PathBuf::from(std::env::var("EV_COW_ACTOR_MOUNT")?);
    require(
        path.parent() == Some(root.as_path()) && fs::symlink_metadata(&path)?.is_dir(),
        "unowned actor mount",
    )?;
    api.prepare("interrupted", "crash-base").await?;
    stop("prepare", &phase);
    let mut mounted = Mounted {
        path,
        active: false,
    };
    mounted.attach(&api.mounts("interrupted").await?)?;
    stop("mount", &phase);
    fs::write(mounted.path.join("file"), "dirty retained")?;
    stop("populate", &phase);
    sync_tree(&mounted.path)?;
    stop("sync", &phase);
    mounted.close()?;
    stop("unmount", &phase);
    api.commit("published", "interrupted").await?;
    stop("commit", &phase);
    api.lease("retained").await?;
    api.protect("retained", "published").await?;
    stop("lease_attach", &phase);
    api.drop_lease("experiment").await?;
    stop("lease_transfer", &phase);
    api.lease = "retained".into();
    api.prepare("ready", "published").await?;
    mounted.attach(&api.mounts("ready").await?)?;
    fs::write(mounted.path.join("file"), "ready dirty")?;
    sync_tree(&mounted.path)?;
    mounted.close()?;
    stop("readiness", &phase);
    api.remove("ready").await?;
    stop("deletion", &phase);
    api.drop_lease("retained").await?;
    stop("acknowledgement", &phase);
    Err("actor failed to exit".into())
}

async fn verify_crash(api: &Api, mounted: &mut Mounted, index: usize) -> Result<()> {
    if index == 10 {
        for key in ["crash-base", "published", "ready", "interrupted"] {
            api.missing(key).await?;
        }
    } else {
        let key = if index >= 5 {
            "published"
        } else {
            "interrupted"
        };
        let want = if index >= 2 {
            "dirty retained"
        } else {
            "original"
        };
        api.stat(
            key,
            if index >= 5 {
                Kind::Committed
            } else {
                Kind::Active
            },
            "crash-base",
        )
        .await?;
        if index >= 5 {
            api.missing("interrupted").await?;
            api.view("recovered", key).await?;
        }
        let key = if index >= 5 { "recovered" } else { key };
        mounted.attach(&api.mounts(key).await?)?;
        assert_file(&mounted.path, "file", want)?;
        mounted.close()?;
        if index == 8 {
            mounted.attach(&api.mounts("ready").await?)?;
            assert_file(&mounted.path, "file", "ready dirty")?;
            mounted.close()?;
        }
        if index == 9 {
            api.missing("ready").await?;
        }
    }
    Ok(())
}

pub async fn crashes(lab: &mut Lab) -> Result<()> {
    for (index, phase) in CRASH_PHASES.iter().enumerate() {
        // each cutpoint owns an independent namespace; the daemon is still private to this lab.
        let mut api = Api::connect(
            &lab.daemon.socket(),
            &format!("crash-{index}"),
            "experiment",
        )
        .await?;
        api.client
            .namespaces()
            .create(api.req(v::CreateNamespaceRequest {
                namespace: Some(v::Namespace {
                    name: api.ns.clone(),
                    ..Default::default()
                }),
            }))
            .await?;
        api.lease("experiment").await?;
        api.prepare("seed", "").await?;
        let path = tempfile::Builder::new()
            .prefix("actor-")
            .tempdir_in(&lab.root)?
            .keep();
        let mut mounted = Mounted {
            path,
            active: false,
        };
        mounted.attach(&api.mounts("seed").await?)?;
        fs::write(mounted.path.join("file"), "original")?;
        sync_tree(&mounted.path)?;
        mounted.close()?;
        api.commit("crash-base", "seed").await?;
        let start = Instant::now();
        let mut cmd = Command::new(std::env::current_exe()?);
        cmd.arg("actor")
            .env("EV_COW_ACTOR_PHASE", phase)
            .env("EV_COW_ACTOR_SOCKET", lab.daemon.socket())
            .env("EV_COW_ACTOR_ROOT", &lab.root)
            .env("EV_COW_ACTOR_NAMESPACE", &api.ns)
            .env("EV_COW_ACTOR_MOUNT", &mounted.path)
            .kill_on_drop(true);
        let output =
            tokio::time::timeout(std::time::Duration::from_secs(90), cmd.output()).await??;
        require(
            output.status.code() == Some(73),
            &format!(
                "actor {phase} failed: {}",
                String::from_utf8_lossy(&output.stderr)
            ),
        )?;
        if matches!(index, 1..=3) {
            mounted.active = true;
            mounted.close()?;
        }
        // a fresh channel observes process failure; never rerun materialization or Prepare.
        api = Api::connect(
            &lab.daemon.socket(),
            &api.ns,
            if index >= 7 { "retained" } else { "experiment" },
        )
        .await?;
        verify_crash(&api, &mut mounted, index).await?;
        for lease in api
            .client
            .leases()
            .list(api.req(v::ListRequest::default()))
            .await?
            .into_inner()
            .leases
        {
            api.drop_lease(&lease.id).await?;
        }
        api.client
            .namespaces()
            .delete(api.req(v::DeleteNamespaceRequest {
                name: api.ns.clone(),
            }))
            .await?;
        evidence(
            "COW_RECOVERY",
            &serde_json::json!({"phase":phase,"exit_code":73,"rematerialized":false,"elapsed_ns":start.elapsed().as_nanos()}),
        );
    }
    lab.api.prepare("ready", "").await?;
    let mut mounted = lab.mounted("ready").await?;
    fs::write(mounted.path.join("file"), "user data")?;
    sync_tree(&mounted.path)?;
    mounted.close()?;
    lab.api.remove("ready").await?;
    require(
        lab.api.mounts("ready").await.is_err(),
        "missing ready storage unexpectedly mountable",
    )?;
    lab.api.missing("ready").await?;
    evidence(
        "COW_RECOVERY",
        &serde_json::json!({"missing_ready":"unavailable","replacement":false}),
    );
    Ok(())
}

pub async fn restart(lab: &mut Lab) -> Result<()> {
    lab.api.prepare("ready", "").await?;
    lab.api.attached("experiment", "ready").await?;
    let mut mounted = lab.mounted("ready").await?;
    fs::write(mounted.path.join("file"), "dirty across daemon restart")?;
    sync_tree(&mounted.path)?;
    mounted.close()?;
    lab.daemon.stop()?;
    lab.daemon.start().await?;
    lab.api = Api::connect(&lab.daemon.socket(), &lab.api.ns, "experiment").await?;
    lab.api.stat("ready", Kind::Active, "").await?;
    lab.api.attached("experiment", "ready").await?;
    mounted.attach(&lab.api.mounts("ready").await?)?;
    assert_file(&mounted.path, "file", "dirty across daemon restart")?;
    mounted.close()?;
    evidence(
        "COW_RECOVERY",
        &serde_json::json!({"owned_daemon_restart":true,"dirty_preserved":true,"prepare_after_restart":false}),
    );
    Ok(())
}
