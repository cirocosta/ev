use ev_store::{
    Error,
    project::{Catalog, Definition, Provisioner, RemovalPolicy, recipe_key},
};
use std::{
    fs,
    io::Write,
    path::Path,
    process::{Command, Stdio},
};
use tokio_util::sync::CancellationToken;
fn git(path: &Path, args: &[&str], input: Option<&[u8]>) -> String {
    let mut command = Command::new("git");
    command
        .current_dir(path)
        .args(args)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_AUTHOR_NAME", "Fixture")
        .env("GIT_AUTHOR_EMAIL", "fixture@example.invalid")
        .env("GIT_COMMITTER_NAME", "Fixture")
        .env("GIT_COMMITTER_EMAIL", "fixture@example.invalid")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if input.is_some() {
        command.stdin(Stdio::piped());
    }
    let mut child = command.spawn().unwrap();
    if let Some(input) = input {
        child.stdin.take().unwrap().write_all(input).unwrap();
    }
    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap().trim().into()
}
fn repository(path: &Path) {
    git(path, &["init", "-b", "main"], None);
    let blob = git(path, &["hash-object", "-w", "--stdin"], Some(b"hello\n"));
    let tree = git(
        path,
        &["mktree"],
        Some(format!("100644 blob {blob}\tREADME\n").as_bytes()),
    );
    let commit = git(path, &["commit-tree", &tree, "-m", "fixture"], None);
    git(path, &["update-ref", "refs/heads/main", &commit], None);
    git(path, &["reset", "--hard", "main"], None);
}
fn definition(path: &Path) -> Definition {
    Definition {
        repository: path.to_str().unwrap().into(),
        base_branch: "main".into(),
    }
}
#[test]
fn catalog_compare_and_swap_preserves_unrelated_settings() {
    let directory = private_temp().unwrap();
    let source = private_temp().unwrap();
    repository(source.path());
    let path = directory.path().join("settings.json");
    fs::write(
        &path,
        b"{\"tailscale\":false,\"service_providers\":[{\"id\":\"native\"}]}",
    )
    .unwrap();
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    }
    let catalog = Catalog::open(&path).unwrap();
    let definition = definition(source.path());
    catalog.put("ev", definition.clone(), None).unwrap();
    assert!(matches!(
        catalog.put("ev", definition.clone(), None),
        Err(Error::Conflict(_))
    ));
    let settings: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    assert_eq!(settings["tailscale"], false);
    assert_eq!(settings["service_providers"][0]["id"], "native");
    catalog.remove("ev", definition).unwrap();
    assert!(catalog.list().unwrap().is_empty());
}
#[test]
fn catalog_rejects_duplicate_keys_and_secret_endpoints() {
    let directory = private_temp().unwrap();
    let path = directory.path().join("settings.json");
    fs::write(&path, b"{\"projects\":{},\"projects\":{}}").unwrap();
    assert!(Catalog::open(&path).is_err());
    for endpoint in [
        "https://user:password@example.com/repo",
        "https://user@example.com/repo",
        "ext::sh -c command",
        "https://example.com/repo?token=secret",
        "-upload-pack=sh",
    ] {
        assert!(
            Definition {
                repository: endpoint.into(),
                base_branch: "main".into()
            }
            .validate("ev")
            .is_err()
        );
    }
    for branch in [
        "refs/heads/main",
        "main~1",
        "--help",
        "bad..name",
        "main.lock",
    ] {
        assert!(
            Definition {
                repository: "https://example.com/repo".into(),
                base_branch: branch.into()
            }
            .validate("ev")
            .is_err()
        );
    }
}
#[tokio::test]
async fn workspace_is_independent_idempotent_and_removal_is_fenced() {
    let source = private_temp().unwrap();
    repository(source.path());
    let state = private_temp().unwrap();
    let provisioner = Provisioner::new(state.path()).unwrap();
    let cancellation = CancellationToken::new();
    let intent = provisioner
        .intent(
            &"a".repeat(32),
            "ev",
            &definition(source.path()),
            &"b".repeat(64),
            None,
        )
        .unwrap();
    let commit = provisioner.select(&intent, &cancellation).await.unwrap();
    let recipe = recipe_key(&intent, &commit);
    provisioner
        .checkout(&intent, &commit, &recipe, &cancellation)
        .await
        .unwrap();
    provisioner.verify(&intent, &recipe).unwrap();
    let workspace = Path::new(&intent.path);
    assert_eq!(
        fs::read_to_string(workspace.join("README")).unwrap(),
        "hello\n"
    );
    assert!(!workspace.join(".git/objects/info/alternates").exists());
    fs::write(workspace.join("README"), "user work\n").unwrap();
    provisioner
        .checkout(&intent, &commit, &recipe, &cancellation)
        .await
        .unwrap();
    assert_eq!(
        fs::read_to_string(workspace.join("README")).unwrap(),
        "user work\n"
    );
    assert!(matches!(
        provisioner
            .remove(&intent, &recipe, RemovalPolicy::RequireClean, &cancellation)
            .await,
        Err(Error::Dirty(_))
    ));
    assert!(
        !provisioner
            .removal_started(&intent, &recipe, &cancellation)
            .await
            .unwrap()
    );
    provisioner
        .remove(
            &intent,
            &recipe,
            RemovalPolicy::DiscardLocalWork,
            &cancellation,
        )
        .await
        .unwrap();
    assert!(!workspace.exists());
    assert!(
        provisioner
            .removal_started(&intent, &recipe, &cancellation)
            .await
            .unwrap()
    );
    assert!(
        provisioner
            .checkout(&intent, &commit, &recipe, &cancellation)
            .await
            .is_err()
    );
    provisioner
        .remove(
            &intent,
            &recipe,
            RemovalPolicy::DiscardLocalWork,
            &cancellation,
        )
        .await
        .unwrap();
}
#[tokio::test]
async fn failed_fetch_never_reuses_stale_selection() {
    let source = private_temp().unwrap();
    repository(source.path());
    let state = private_temp().unwrap();
    let provisioner = Provisioner::new(state.path()).unwrap();
    let cancellation = CancellationToken::new();
    let intent = provisioner
        .intent(
            &"a".repeat(32),
            "ev",
            &definition(source.path()),
            &"b".repeat(64),
            None,
        )
        .unwrap();
    provisioner.select(&intent, &cancellation).await.unwrap();
    git(
        source.path(),
        &["update-ref", "-d", "refs/heads/main"],
        None,
    );
    assert!(provisioner.select(&intent, &cancellation).await.is_err());
}
#[tokio::test]
async fn tampered_owner_and_bindings_are_rejected() {
    let source = private_temp().unwrap();
    repository(source.path());
    let state = private_temp().unwrap();
    let provisioner = Provisioner::new(state.path()).unwrap();
    let cancellation = CancellationToken::new();
    let intent = provisioner
        .intent(
            &"a".repeat(32),
            "ev",
            &definition(source.path()),
            &"b".repeat(64),
            None,
        )
        .unwrap();
    let commit = provisioner.select(&intent, &cancellation).await.unwrap();
    let recipe = recipe_key(&intent, &commit);
    provisioner
        .checkout(&intent, &commit, &recipe, &cancellation)
        .await
        .unwrap();
    let mut wrong = intent.clone();
    wrong.path = source.path().to_string_lossy().into();
    assert!(
        provisioner
            .remove(
                &wrong,
                &recipe,
                RemovalPolicy::DiscardLocalWork,
                &cancellation
            )
            .await
            .is_err()
    );
    assert!(source.path().join("README").exists());
    fs::write(Path::new(&intent.path).join(".git/ev-owner.json"), "{}").unwrap();
    assert!(provisioner.verify(&intent, &recipe).is_err());
}
fn private_temp() -> std::io::Result<tempfile::TempDir> {
    use std::os::unix::fs::PermissionsExt;
    tempfile::Builder::new()
        .permissions(std::fs::Permissions::from_mode(0o700))
        .tempdir()
}

#[cfg(unix)]
#[tokio::test]
async fn non_utf8_git_names_remain_independent_and_do_not_block_safe_removal() {
    use std::{ffi::OsString, os::unix::ffi::OsStringExt};
    let source = private_temp().unwrap();
    repository(source.path());
    let filename = OsString::from_vec(b"raw-\xff".to_vec());
    fs::write(source.path().join(&filename), "original bytes\n").unwrap();
    git(source.path(), &["add", "--all"], None);
    git(source.path(), &["commit", "-m", "byte path"], None);
    let state = private_temp().unwrap();
    let provisioner = Provisioner::new(state.path()).unwrap();
    let cancellation = CancellationToken::new();
    let intent = provisioner
        .intent(
            &"a".repeat(32),
            "ev",
            &definition(source.path()),
            &"b".repeat(64),
            None,
        )
        .unwrap();
    let commit = provisioner.select(&intent, &cancellation).await.unwrap();
    let recipe = recipe_key(&intent, &commit);
    provisioner
        .checkout(&intent, &commit, &recipe, &cancellation)
        .await
        .unwrap();
    provisioner.verify(&intent, &recipe).unwrap();
    let materialized = Path::new(&intent.path).join(&filename);
    assert_eq!(fs::read(&materialized).unwrap(), b"original bytes\n");
    fs::write(&materialized, "local edit\n").unwrap();
    assert_eq!(
        fs::read(source.path().join(&filename)).unwrap(),
        b"original bytes\n"
    );
    assert!(matches!(
        provisioner
            .remove(&intent, &recipe, RemovalPolicy::RequireClean, &cancellation)
            .await,
        Err(Error::Dirty(_))
    ));
    fs::write(&materialized, "original bytes\n").unwrap();
    provisioner
        .remove(&intent, &recipe, RemovalPolicy::RequireClean, &cancellation)
        .await
        .unwrap();
    assert!(!Path::new(&intent.path).exists());
}

#[tokio::test]
async fn version_volumes_are_shared_and_session_copies_are_independent() {
    use ev_store::{
        project::switch_branch,
        volume::{Spec, Stage, Volumes},
    };
    let source = private_temp().unwrap();
    repository(source.path());
    let state = private_temp().unwrap();
    let provisioner = Provisioner::new(state.path().join("managed")).unwrap();
    let volumes = Volumes::open(state.path().join("volumes")).unwrap();
    let definition = definition(source.path());
    let cancel = CancellationToken::new();
    let commit = provisioner.resolve(&definition, &cancel).await.unwrap();
    let version = provisioner
        .version_volume(&volumes, &definition, &commit, &cancel)
        .await
        .unwrap();
    assert_eq!(version.labels["commit"], commit);
    assert_eq!(
        provisioner
            .version_volume(&volumes, &definition, &commit, &cancel)
            .await
            .unwrap(),
        version
    );
    // the source moves on; the recorded version does not.
    fs::write(source.path().join("README"), "newer\n").unwrap();
    git(source.path(), &["commit", "-qam", "newer"], None);
    let newer = provisioner.resolve(&definition, &cancel).await.unwrap();
    assert_ne!(newer, commit);
    assert!(
        provisioner
            .version_volume(&volumes, &definition, "0".repeat(40).as_str(), &cancel)
            .await
            .is_err()
    );
    // a commit fetched for another branch is not a version of this one.
    git(source.path(), &["checkout", "-qb", "dev"], None);
    fs::write(source.path().join("README"), "dev\n").unwrap();
    git(source.path(), &["commit", "-qam", "dev"], None);
    let dev = Definition {
        base_branch: "dev".into(),
        ..definition.clone()
    };
    let other = provisioner.resolve(&dev, &cancel).await.unwrap();
    assert!(
        provisioner
            .version_volume(&volumes, &definition, &other, &cancel)
            .await
            .is_err()
    );
    git(source.path(), &["checkout", "-q", "main"], None);

    let mut sessions = Vec::new();
    for name in ["one", "two"] {
        let spec = Spec {
            handle: Volumes::new_handle().unwrap(),
            labels: [("session".to_owned(), name.to_owned())].into(),
        };
        let Stage::Staged(mut staged) = volumes.stage(&spec).unwrap() else {
            panic!("new volume");
        };
        let reader = volumes.reader(&version.handle).unwrap();
        staged
            .copy_in(&reader, Path::new(""), Path::new("api"), &|| false)
            .unwrap();
        switch_branch(
            &staged.data().join("api"),
            &format!("ev/task/{name}"),
            &commit,
            &cancel,
        )
        .await
        .unwrap();
        sessions.push(staged.publish().unwrap());
    }
    let one = sessions[0].path.join("api");
    let two = sessions[1].path.join("api");
    assert_eq!(fs::read_to_string(one.join("README")).unwrap(), "hello\n");
    assert_eq!(
        git(&one, &["rev-parse", "--abbrev-ref", "HEAD"], None),
        "ev/task/one"
    );
    assert_eq!(git(&one, &["status", "--porcelain"], None), "");
    fs::write(one.join("README"), "edited\n").unwrap();
    git(&one, &["commit", "-qam", "edit"], None);
    assert_eq!(fs::read_to_string(two.join("README")).unwrap(), "hello\n");
    assert_eq!(git(&two, &["rev-parse", "HEAD"], None), commit);
    assert_eq!(
        fs::read_to_string(version.path.join("README")).unwrap(),
        "hello\n"
    );
}
