use super::backend::{Api, Lab, Result, assert_file, command, require, sync_tree};
use containerd_client::{services::v1 as v, tonic::Code};
use ev_cow_lab::{IMAGE, evidence, sample};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{fs, time::Instant};
use tokio::process::Command;

async fn content(api: &Api, digest: &str) -> Result<Value> {
    let mut stream = api
        .client
        .content()
        .read(api.req(v::ReadContentRequest {
            digest: digest.into(),
            ..Default::default()
        }))
        .await?
        .into_inner();
    let mut bytes = Vec::new();
    while let Some(part) = stream.message().await? {
        require(
            bytes.len() + part.data.len() <= 4 << 20,
            "image JSON too large",
        )?;
        bytes.extend(part.data);
    }
    require(
        format!("sha256:{:x}", Sha256::digest(&bytes)) == digest,
        "image metadata digest mismatch",
    )?;
    Ok(serde_json::from_slice(&bytes)?)
}

async fn acquire_image(lab: &Lab) -> Result<String> {
    let start = Instant::now();
    // ctr is only a pinned pull/unpack adapter. All runtime and retention effects use RPCs.
    command(
        Command::new("ctr")
            .arg("--address")
            .arg(lab.daemon.socket())
            .arg("--namespace")
            .arg(&lab.api.ns)
            .args([
                "images",
                "pull",
                "--platform",
                "linux/amd64",
                "--snapshotter",
                "overlayfs",
                IMAGE,
            ]),
        180,
    )
    .await?;
    sample("image_acquire_unpack", 0, start);
    let image = lab
        .api
        .client
        .images()
        .get(lab.api.req(v::GetImageRequest { name: IMAGE.into() }))
        .await?
        .into_inner()
        .image
        .ok_or("missing image")?;
    let target = image.target.ok_or("image target absent")?;
    require(
        IMAGE.ends_with(&target.digest),
        "pulled target is not pinned digest",
    )?;
    let index = content(&lab.api, &target.digest).await?;
    let manifest = if let Some(manifests) = index["manifests"].as_array() {
        let desc = manifests
            .iter()
            .find(|m| m["platform"]["os"] == "linux" && m["platform"]["architecture"] == "amd64")
            .ok_or("no linux/amd64 image")?;
        content(
            &lab.api,
            desc["digest"].as_str().ok_or("no manifest digest")?,
        )
        .await?
    } else {
        index
    };
    let config = content(
        &lab.api,
        manifest["config"]["digest"]
            .as_str()
            .ok_or("no config digest")?,
    )
    .await?;
    let diffs = config["rootfs"]["diff_ids"]
        .as_array()
        .ok_or("no diff IDs")?;
    let mut chain = String::new();
    for diff in diffs {
        let diff = diff.as_str().ok_or("invalid diff ID")?;
        chain = if chain.is_empty() {
            diff.into()
        } else {
            format!("sha256:{:x}", Sha256::digest(format!("{chain} {diff}")))
        };
    }
    require(!chain.is_empty(), "empty rootfs chain")?;
    lab.api
        .stat(&chain, v::snapshots::Kind::Committed, "")
        .await?;
    Ok(chain)
}

pub async fn roots(lab: &mut Lab) -> Result<()> {
    let chain = acquire_image(lab).await?;
    lab.api.prepare("workspace", "").await?;
    let mut workspace = lab.mounted("workspace").await?;
    fs::write(workspace.path.join("file"), "retained")?;
    sync_tree(&workspace.path)?;
    for (id, script) in [
        (
            "first",
            "echo private > /root-only; echo changed > /workspace/file; sync",
        ),
        (
            "second",
            "test ! -e /root-only && test \"$(cat /workspace/file)\" = changed",
        ),
    ] {
        let start = Instant::now();
        run_task(lab, id, &chain, &workspace.path, script).await?;
        lab.api.missing(&format!("root-{id}")).await?;
        sample(&format!("runtime/{id}/write_retire"), 0, start);
    }
    assert_file(&workspace.path, "file", "changed\n")?;
    workspace.close()?;
    lab.api
        .client
        .images()
        .delete(lab.api.req(v::DeleteImageRequest {
            name: IMAGE.into(),
            sync: true,
            ..Default::default()
        }))
        .await?;
    evidence(
        "COW_RUNTIME",
        &json!({"image":IMAGE,"tasks":2,"private_root_retired":true,"workspace_retained":true}),
    );
    Ok(())
}

async fn run_task(
    lab: &Lab,
    id: &str,
    chain: &str,
    workspace: &std::path::Path,
    script: &str,
) -> Result<()> {
    let key = format!("root-{id}");
    lab.api.prepare(&key, chain).await?;
    let spec = json!({"ociVersion":"1.0.2","root":{"path":"rootfs","readonly":false},
        "process":{"terminal":false,"user":{"uid":0,"gid":0},"args":["/bin/sh","-c",script],"cwd":"/","env":["PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin"],"noNewPrivileges":true},
        "mounts":[{"destination":"/proc","type":"proc","source":"proc","options":["nosuid","noexec","nodev"]},{"destination":"/dev","type":"tmpfs","source":"tmpfs","options":["nosuid","strictatime","mode=755","size=65536k"]},{"destination":"/workspace","type":"bind","source":workspace,"options":["rbind","rw","nosuid","nodev"]}],
        "linux":{"namespaces":[{"type":"pid"},{"type":"ipc"},{"type":"uts"},{"type":"mount"},{"type":"network"}]}});
    lab.api
        .client
        .containers()
        .create(lab.api.req(v::CreateContainerRequest {
            container: Some(v::Container {
                id: id.into(),
                image: IMAGE.into(),
                runtime: Some(v::container::Runtime {
                    name: "io.containerd.runc.v2".into(),
                    options: None,
                }),
                spec: Some(prost_types::Any {
                    type_url: "types.containerd.io/opencontainers/runtime-spec/1/Spec".into(),
                    value: serde_json::to_vec(&spec)?,
                }),
                snapshotter: "overlayfs".into(),
                snapshot_key: key.clone(),
                ..Default::default()
            }),
        }))
        .await?;
    let result = execute_task(lab, id, &key).await;
    finish_task(result, async {
        let deleted = lab
            .api
            .client
            .tasks()
            .delete(lab.api.req(v::DeleteTaskRequest {
                container_id: id.into(),
            }))
            .await;
        require(
            deleted.is_ok() || matches!(deleted,Err(ref e) if e.code()==Code::NotFound),
            "task deletion uncertain; retain backing",
        )?;
        lab.api
            .client
            .containers()
            .delete(lab.api.req(v::DeleteContainerRequest { id: id.into() }))
            .await?;
        lab.api.remove(&key).await?;
        Ok(())
    })
    .await
}

async fn execute_task(lab: &Lab, id: &str, key: &str) -> Result<()> {
    lab.api
        .client
        .tasks()
        .create(lab.api.req(v::CreateTaskRequest {
            container_id: id.into(),
            rootfs: lab.api.mounts(key).await?,
            ..Default::default()
        }))
        .await?;
    lab.api
        .client
        .tasks()
        .start(lab.api.req(v::StartRequest {
            container_id: id.into(),
            ..Default::default()
        }))
        .await?;
    let response = lab
        .api
        .client
        .tasks()
        .wait(lab.api.req(v::WaitRequest {
            container_id: id.into(),
            ..Default::default()
        }))
        .await?
        .into_inner();
    require(
        response.exit_status == 0,
        &format!("task {id} exited {}", response.exit_status),
    )?;
    Ok::<_, Box<dyn std::error::Error + Send + Sync>>(())
}

async fn finish_task(
    execution: Result<()>,
    retirement: impl std::future::Future<Output = Result<()>>,
) -> Result<()> {
    // an execution error may be a lost mutation response, not proof of absence.
    // Retain metadata, snapshot and lease until reconciliation can prove safety.
    execution?;
    retirement.await
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[tokio::test]
    async fn uncertain_task_creation_does_not_poll_retirement_effects() {
        // a deadline can expire while the server still creates the task. Even
        // immediate NotFound cleanup replies cannot prove that work completed.
        let execution: Result<()> = tokio::time::timeout(
            Duration::from_millis(1),
            std::future::pending::<Result<()>>(),
        )
        .await
        .map_err(|e| Box::new(e) as Box<dyn std::error::Error + Send + Sync>)
        .and_then(std::convert::identity);
        let mut effects = Vec::new();
        let result = finish_task(execution, async {
            effects.extend([
                "Kill:NotFound",
                "DeleteTask:NotFound",
                "DeleteContainer",
                "RemoveSnapshot",
            ]);
            Ok(())
        })
        .await;
        assert!(result.is_err());
        assert!(effects.is_empty(), "uncertain creation retired backing");
    }

    #[tokio::test]
    async fn acknowledged_execution_polls_retirement_and_preserves_its_error() {
        let mut retired = false;
        let result = finish_task(Ok(()), async {
            retired = true;
            Err("retirement uncertain".into())
        })
        .await;
        assert!(retired);
        assert_eq!(result.unwrap_err().to_string(), "retirement uncertain");
    }
}
