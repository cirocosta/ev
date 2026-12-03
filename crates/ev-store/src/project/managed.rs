use super::Definition;
use crate::volume::{Spec, Stage, Volume, Volumes};
use crate::{Error, Result, fs, hex, invalid, random_id, valid_hex};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashMap},
    fs::{self as stdfs, File},
    io::{self, Read as _},
    os::unix::{
        ffi::OsStrExt as _,
        fs::{PermissionsExt as _, symlink},
        process::CommandExt,
    },
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tokio::{io::AsyncReadExt, process::Command};
use tokio_util::sync::CancellationToken;

const MATERIALIZATION: &str = "git-copy-v1";
const VOLUME: &str = "git-volume-v1";
const RECIPE_POLICY: &str =
    "sha1;full-ancestry;raw-blobs;no-conversions;no-gitlinks;private-admin;v1";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceIntent {
    pub materialization: String,
    pub alias: String,
    pub endpoint: String,
    pub endpoint_hash: String,
    pub repository: String,
    pub request_hash: String,
    pub base_ref: String,
    pub id: String,
    pub path: String,
    pub branch: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Owner {
    kind: String,
    id: String,
    request: String,
    endpoint: String,
    commit: String,
    recipe: String,
}

/// Whether removal may discard local work in an owned workspace.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemovalPolicy {
    RequireClean,
    /// Skip the Git cleanliness check; ownership checks still apply.
    DiscardLocalWork,
}

#[derive(Debug, Clone)]
pub struct Provisioner {
    root: PathBuf,
}

impl Provisioner {
    pub fn new(root: impl AsRef<Path>) -> Result<Self> {
        if !root.as_ref().is_absolute() {
            return Err(invalid("managed state root must be absolute"));
        }
        fs::private_dir(root.as_ref())?;
        let root = stdfs::canonicalize(root)?;
        for name in ["repositories", "workspaces", "staging"] {
            fs::private_dir(&root.join(name))?;
        }
        fs::sync(&root)?;
        if let Some(parent) = root.parent() {
            fs::sync(parent)?;
        }
        Ok(Self { root })
    }
    /// The provisioner of a root [`Self::new`] prepared, for checks such
    /// as [`Self::verify`], under the same root policy. Opening it creates
    /// and syncs nothing, though `verify` and the workspace operations
    /// still create a missing `workspaces` directory.
    pub fn existing(root: impl AsRef<Path>) -> Result<Self> {
        if !root.as_ref().is_absolute() {
            return Err(invalid("managed state root must be absolute"));
        }
        // as `new` does, check the root as named, so a symlink is refused.
        fs::check_private_dir(root.as_ref())?;
        let root = stdfs::canonicalize(root)?;
        Ok(Self { root })
    }
    pub fn root(&self) -> &Path {
        &self.root
    }
    pub fn path(&self, id: &str) -> Result<PathBuf> {
        if !valid_hex(id, 32) {
            return Err(invalid("invalid managed session id"));
        }
        Ok(self.root.join("workspaces").join(id))
    }
    pub fn intent(
        &self,
        id: &str,
        alias: &str,
        definition: &Definition,
        request_hash: &str,
        base_override: Option<&str>,
    ) -> Result<WorkspaceIntent> {
        let mut definition = definition.clone();
        if let Some(branch) = base_override {
            definition.base_branch = branch.into();
        }
        definition.validate(alias)?;
        if !valid_hex(request_hash, 64) {
            return Err(invalid("invalid project request hash"));
        }
        Ok(WorkspaceIntent {
            materialization: MATERIALIZATION.into(),
            alias: alias.into(),
            endpoint: definition.repository.clone(),
            endpoint_hash: definition.endpoint_hash(),
            repository: definition.identity(),
            request_hash: request_hash.into(),
            base_ref: format!("refs/heads/{}", definition.base_branch),
            id: id.into(),
            path: self.path(id)?.to_string_lossy().into_owned(),
            branch: format!("ev/task/{id}"),
        })
    }
    fn binding(&self, workspace: &WorkspaceIntent) -> Result<()> {
        let definition = Definition {
            repository: workspace.endpoint.clone(),
            base_branch: workspace
                .base_ref
                .strip_prefix("refs/heads/")
                .unwrap_or_default()
                .into(),
        };
        definition.validate(&workspace.alias)?;
        if workspace.materialization != MATERIALIZATION
            || workspace.path != self.path(&workspace.id)?.to_string_lossy()
            || workspace.endpoint_hash != definition.endpoint_hash()
            || workspace.repository != definition.identity()
            || workspace.branch != format!("ev/task/{}", workspace.id)
            || !valid_hex(&workspace.request_hash, 64)
        {
            return Err(invalid(
                "managed binding does not match owned paths and endpoint",
            ));
        }
        fs::private_dir(&self.root.join("workspaces"))?;
        Ok(())
    }
    fn cache(&self, endpoint_hash: &str) -> PathBuf {
        self.root
            .join("repositories")
            .join(format!("{endpoint_hash}.git"))
    }
    fn removal(&self, workspace: &WorkspaceIntent) -> PathBuf {
        self.root
            .join("staging")
            .join(format!("remove-{}", workspace.id))
    }
    fn workspace_lock(&self, workspace: &WorkspaceIntent) -> PathBuf {
        self.root
            .join("staging")
            .join(format!("workspace-{}.lock", workspace.id))
    }

    /// Fetch an exact branch and return the immutable selection. The caller must
    /// commit the corresponding `workspace_base` event before calling checkout.
    pub async fn select(
        &self,
        workspace: &WorkspaceIntent,
        cancellation: &CancellationToken,
    ) -> Result<String> {
        self.binding(workspace)?;
        self.fetch(
            &workspace.endpoint,
            &workspace.endpoint_hash,
            &workspace.base_ref,
            &format!(
                "refs/remotes/origin/{}",
                workspace.base_ref.trim_start_matches("refs/heads/")
            ),
            cancellation,
        )
        .await
    }

    /// Resolve the remote's symbolic HEAD, not the acquisition cache's HEAD.
    pub async fn default_branch(
        &self,
        repository: &str,
        cancellation: &CancellationToken,
    ) -> Result<String> {
        Definition::validate_repository(repository)?;
        let output = run_git(
            &self.root,
            &[
                "ls-remote",
                "--exit-code",
                "--symref",
                "--",
                repository,
                "HEAD",
            ],
            false,
            cancellation,
        )
        .await?;
        let branch = output
            .lines()
            .find_map(|line| {
                line.strip_prefix("ref: refs/heads/")?
                    .strip_suffix("\tHEAD")
            })
            .ok_or_else(|| {
                invalid("Git repository has no default branch; select a branch explicitly")
            })?;
        Ok(branch.to_owned())
    }

    /// Resolve a definition's branch to its current commit, fetching it into
    /// the shared acquisition cache.
    pub async fn resolve(
        &self,
        definition: &Definition,
        cancellation: &CancellationToken,
    ) -> Result<String> {
        self.fetch(
            &definition.repository,
            &definition.endpoint_hash(),
            &format!("refs/heads/{}", definition.base_branch),
            &format!("refs/remotes/origin/{}", definition.base_branch),
            cancellation,
        )
        .await
    }

    /// Record one live imported version as a hint that an endpoint is primed.
    pub async fn remember_prefetch(&self, volume: &Volume) -> Result<()> {
        let (Some(branch), Some(commit)) =
            (volume.labels.get("branch"), volume.labels.get("commit"))
        else {
            return Ok(());
        };
        let admin = volume.path.join(".git");
        plain_directory(&admin)?;
        let config = admin.join("config");
        let metadata = stdfs::symlink_metadata(&config)?;
        if !metadata.is_file() || metadata.len() > 32 * 1024 {
            return Ok(());
        }
        let output = run_git(
            &self.root,
            &[
                "config",
                "--no-includes",
                "--file",
                path_str(&config)?,
                "--null",
                "--get-all",
                "remote.origin.url",
            ],
            true,
            &CancellationToken::new(),
        )
        .await?;
        let Some(repository) = output.strip_suffix('\0') else {
            return Ok(());
        };
        let definition = Definition {
            repository: repository.into(),
            base_branch: branch.clone(),
        };
        definition.validate_source()?;
        if !matches_version(volume, &version_spec(&definition, commit)?) {
            return Ok(());
        }
        let hint = self
            .cache(&definition.endpoint_hash())
            .with_extension("prefetched");
        let pending = hint.with_extension(format!("prefetched-{}", random_id(8)?));
        // following the link makes deletion of its representative volume a miss.
        symlink(&volume.path, &pending)?;
        if let Err(error) = stdfs::rename(&pending, &hint) {
            let _ = stdfs::remove_file(&pending);
            return Err(error.into());
        }
        Ok(())
    }

    /// Probe only a cold, locally primed endpoint. The hint never selects a commit.
    pub async fn prefetched_tip(
        &self,
        volumes: &Volumes,
        definition: &Definition,
        cancellation: &CancellationToken,
    ) -> Result<Option<String>> {
        let cache = self.cache(&definition.endpoint_hash());
        let absent = || matches!(stdfs::symlink_metadata(&cache), Err(error) if error.kind() == io::ErrorKind::NotFound);
        if !absent() || !cache.with_extension("prefetched").is_dir() {
            return Ok(None);
        }
        let _lock = lock(&cache.with_extension("lock"), cancellation).await?;
        if !absent() || !cache.with_extension("prefetched").is_dir() {
            return Ok(None);
        }
        // Git can apply gitdir and remote URL includes before the cache exists.
        let git_dir = format!("--git-dir={}", path_str(&cache)?);
        let origin = format!("remote.origin.url={}", definition.repository);
        let context = [git_dir.as_str(), "-c", origin.as_str()];
        let config = [
            context.as_slice(),
            &["config", "--list", "--name-only", "--null"],
        ]
        .concat();
        let result = run_git(&self.root, &config, false, cancellation).await;
        cancellation_check(cancellation)?;
        // onbranch includes need the initialized cache's symbolic HEAD.
        if !result.is_ok_and(|keys| {
            !keys
                .split('\0')
                .any(|key| key.starts_with("includeif.onbranch:"))
        }) {
            return Ok(None);
        }
        let url_args = [
            context.as_slice(),
            &["ls-remote", "--get-url", "--", &definition.repository],
        ]
        .concat();
        let effective_url = run_git(&self.root, &url_args, false, cancellation).await;
        cancellation_check(cancellation)?;
        // a relative rewrite would be resolved from a different directory by fetch.
        if !effective_url.is_ok_and(|url| {
            url.strip_suffix('\n')
                .is_some_and(|url| Definition::validate_repository(url).is_ok())
        }) {
            return Ok(None);
        }
        let head = format!("refs/heads/{}", definition.base_branch);
        let args = [
            git_dir.as_str(),
            "-c",
            origin.as_str(),
            "ls-remote",
            "--exit-code",
            "--refs",
            "--",
            &definition.repository,
            &head,
        ];
        let output = tokio::time::timeout(
            Duration::from_secs(3),
            run_git(&self.root, &args, false, cancellation),
        )
        .await;
        cancellation_check(cancellation)?;
        let Ok(Ok(output)) = output else {
            return Ok(None);
        };
        let Some(tip) = output.lines().find_map(|line| {
            let (tip, reference) = line.split_once('\t')?;
            (reference == head && valid_hex(tip, 40)).then_some(tip)
        }) else {
            return Ok(None);
        };
        let spec = version_spec(definition, tip)?;
        Ok(volumes
            .get(&spec.handle)?
            .filter(|volume| matches_version(volume, &spec))
            .map(|_| tip.to_owned()))
    }

    /// Fetch a pull request's head from its base repository, which serves
    /// the heads of forks too, into the shared acquisition cache as the
    /// branch `pull/NUMBER`; see [`Self::pull_definition`].
    pub async fn resolve_pull(
        &self,
        repository: &str,
        number: u64,
        cancellation: &CancellationToken,
    ) -> Result<String> {
        let definition = Self::pull_definition(repository, number);
        definition.validate_source()?;
        self.fetch(
            repository,
            &definition.endpoint_hash(),
            &format!("refs/pull/{number}/head"),
            &format!("refs/remotes/origin/{}", definition.base_branch),
            cancellation,
        )
        .await
    }

    /// The definition whose version volumes hold a pull request's head.
    pub fn pull_definition(repository: &str, number: u64) -> Definition {
        Definition {
            repository: repository.into(),
            base_branch: format!("pull/{number}"),
        }
    }

    /// Whether the acquisition cache of `repository` holds `commit`.
    pub async fn contains(
        &self,
        repository: &str,
        commit: &str,
        cancellation: &CancellationToken,
    ) -> Result<bool> {
        if !valid_hex(commit, 40) {
            return Err(invalid("versions are full SHA-1 commits"));
        }
        let hash = hex(&Sha256::digest(repository.as_bytes()));
        let cache = self.cache(&hash);
        let _lock = lock(&cache.with_extension("lock"), cancellation).await?;
        safe_admin(&cache, true)?;
        Ok(run_git(
            &cache,
            &["cat-file", "-e", &format!("{commit}^{{commit}}")],
            true,
            cancellation,
        )
        .await
        .is_ok())
    }

    async fn fetch(
        &self,
        endpoint: &str,
        endpoint_hash: &str,
        base_ref: &str,
        remote: &str,
        cancellation: &CancellationToken,
    ) -> Result<String> {
        let cache = self.cache(endpoint_hash);
        let _lock = lock(&cache.with_extension("lock"), cancellation).await?;
        self.ensure_repository(endpoint, endpoint_hash, cancellation)
            .await?;
        let selection = format!("+{base_ref}:{remote}");
        run_git(
            &cache,
            &[
                "fetch",
                "--no-tags",
                "--no-recurse-submodules",
                endpoint,
                &selection,
            ],
            false,
            cancellation,
        )
        .await
        .map_err(|error| match error {
            Error::Cancelled => error,
            _ => invalid("project fetch failed; check repository access and base branch"),
        })?;
        let selected = run_git(
            &cache,
            &["rev-parse", "--verify", &format!("{remote}^{{commit}}")],
            true,
            cancellation,
        )
        .await?;
        let selected = selected.trim();
        if !valid_hex(selected, 40) {
            return Err(invalid("managed repositories require SHA-1 commits"));
        }
        Ok(selected.into())
    }

    /// The sealed volume holding a checkout of one commit of a definition. Every
    /// session that mounts this version copies it; nothing writes to it. The
    /// commit must already be in the cache, so resolve or fetch first.
    pub async fn version_volume(
        &self,
        volumes: &Volumes,
        definition: &Definition,
        commit: &str,
        cancellation: &CancellationToken,
    ) -> Result<Volume> {
        let spec = version_spec(definition, commit)?;
        if let Some(volume) = volumes.get(&spec.handle)? {
            return Ok(volume);
        }
        let Stage::Staged(staged) = volumes.stage(&spec)? else {
            return volumes
                .get(&spec.handle)?
                .ok_or_else(|| invalid("version volume disappeared"));
        };
        let stage = staged.data();
        stdfs::remove_dir(&stage)?;
        {
            let cache = self.cache(&definition.endpoint_hash());
            let _cache_lock = lock(&cache.with_extension("lock"), cancellation).await?;
            safe_admin(&cache, true)?;
            run_git(
                &cache,
                &["cat-file", "-e", &format!("{commit}^{{commit}}")],
                true,
                cancellation,
            )
            .await
            .map_err(|_| invalid("the commit is not in the repository's fetched history"))?;
            run_git(
                &cache,
                &[
                    "merge-base",
                    "--is-ancestor",
                    commit,
                    &format!("refs/remotes/origin/{}", definition.base_branch),
                ],
                true,
                cancellation,
            )
            .await
            .map_err(|_| {
                invalid(format!(
                    "the commit is not in the history of branch {}",
                    definition.base_branch
                ))
            })?;
            run_git(
                &self.root,
                &[
                    "clone",
                    "--quiet",
                    "--no-checkout",
                    "--no-hardlinks",
                    "--template=",
                    "--",
                    path_str(&cache)?,
                    path_str(&stage)?,
                ],
                true,
                cancellation,
            )
            .await?;
        }
        materialize(
            &stage,
            &definition.repository,
            &definition.base_branch,
            &format!("refs/heads/{}", definition.base_branch),
            commit,
            cancellation,
        )
        .await?;
        cancellation_check(cancellation)?;
        staged.publish()
    }

    async fn ensure_repository(
        &self,
        endpoint: &str,
        endpoint_hash: &str,
        cancellation: &CancellationToken,
    ) -> Result<()> {
        let cache = self.cache(endpoint_hash);
        match stdfs::symlink_metadata(&cache) {
            Ok(_) => {
                fs::private_dir(&cache)?;
                safe_admin(&cache, true)?;
                let bare = run_git(
                    &cache,
                    &["config", "--local", "--get", "core.bare"],
                    true,
                    cancellation,
                )
                .await?;
                let managed = run_git(
                    &cache,
                    &["config", "--local", "--get", "ev.managed"],
                    true,
                    cancellation,
                )
                .await?;
                let origin = run_git(
                    &cache,
                    &["config", "--local", "--get", "remote.origin.url"],
                    true,
                    cancellation,
                )
                .await?;
                if bare.trim() != "true" || managed.trim() != "1" || origin.trim() != endpoint {
                    return Err(invalid(
                        "unowned or changed managed cache; inspect it manually",
                    ));
                }
                Ok(())
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                let stage = cache.with_extension("git.pending");
                fresh_stage(&stage)?;
                run_git(
                    &self.root,
                    &[
                        "init",
                        "--bare",
                        "--object-format=sha1",
                        "--template=",
                        path_str(&stage)?,
                    ],
                    true,
                    cancellation,
                )
                .await?;
                run_git(
                    &stage,
                    &["config", "remote.origin.url", endpoint],
                    true,
                    cancellation,
                )
                .await?;
                run_git(&stage, &["config", "ev.managed", "1"], true, cancellation).await?;
                publish(&stage, &cache)
            }
            Err(error) => Err(error.into()),
        }
    }

    /// Materialize the recorded commit in an independent private checkout. An
    /// existing published checkout is verified and never rebuilt or overwritten.
    pub async fn checkout(
        &self,
        workspace: &WorkspaceIntent,
        commit: &str,
        recipe: &str,
        cancellation: &CancellationToken,
    ) -> Result<()> {
        self.binding(workspace)?;
        if !valid_hex(commit, 40) || recipe != recipe_key(workspace, commit) {
            return Err(invalid("recorded materialization recipe changed"));
        }
        let _lock = lock(&self.workspace_lock(workspace), cancellation).await?;
        if present(&self.removal(workspace).with_extension("json"))? {
            return Err(invalid(
                "workspace removal started; finish deletion instead of provisioning",
            ));
        }
        let destination = Path::new(&workspace.path);
        if stdfs::symlink_metadata(destination).is_ok() {
            self.verify(workspace, recipe)?;
            return fs::sync(
                destination
                    .parent()
                    .ok_or_else(|| invalid("workspace has no parent"))?,
            );
        }
        let stage = self
            .root
            .join("staging")
            .join(format!("workspace-{}", workspace.id));
        fresh_stage(&stage)?;
        {
            let cache = self.cache(&workspace.endpoint_hash);
            let _cache_lock = lock(&cache.with_extension("lock"), cancellation).await?;
            safe_admin(&cache, true)?;
            run_git(
                &self.root,
                &[
                    "clone",
                    "--quiet",
                    "--no-checkout",
                    "--no-hardlinks",
                    "--template=",
                    "--",
                    path_str(&cache)?,
                    path_str(&stage)?,
                ],
                true,
                cancellation,
            )
            .await?;
        }
        materialize(
            &stage,
            &workspace.endpoint,
            &workspace.branch,
            &workspace.base_ref,
            commit,
            cancellation,
        )
        .await?;
        let owner = Owner {
            kind: "workspace".into(),
            id: workspace.id.clone(),
            request: workspace.request_hash.clone(),
            endpoint: workspace.endpoint.clone(),
            commit: commit.into(),
            recipe: recipe.into(),
        };
        fs::replace(
            &stage.join(".git/ev-owner.json"),
            &serde_json::to_vec(&owner)?,
        )?;
        cancellation_check(cancellation)?;
        publish(&stage, destination)
    }

    pub fn verify(&self, workspace: &WorkspaceIntent, recipe: &str) -> Result<()> {
        self.binding(workspace)?;
        plain_directory(Path::new(&workspace.path))?;
        safe_admin(&Path::new(&workspace.path).join(".git"), false)?;
        let owner = read_owner(&Path::new(&workspace.path).join(".git/ev-owner.json"))?;
        match_owner(&owner, workspace, recipe)
    }

    pub async fn removal_started(
        &self,
        workspace: &WorkspaceIntent,
        recipe: &str,
        cancellation: &CancellationToken,
    ) -> Result<bool> {
        self.binding(workspace)?;
        let _lock = lock(&self.workspace_lock(workspace), cancellation).await?;
        let Some(owner) = optional_owner(&self.removal(workspace).with_extension("json"))? else {
            return Ok(false);
        };
        match_owner(&owner, workspace, recipe)?;
        Ok(true)
    }

    /// A durable receipt fences future provisioning and allows deletion to
    /// resume after a crash without trusting partially removed administration.
    pub async fn remove(
        &self,
        workspace: &WorkspaceIntent,
        recipe: &str,
        policy: RemovalPolicy,
        cancellation: &CancellationToken,
    ) -> Result<()> {
        self.binding(workspace)?;
        let _lock = lock(&self.workspace_lock(workspace), cancellation).await?;
        let destination = self.removal(workspace);
        let receipt = destination.with_extension("json");
        let owner = if let Some(owner) = optional_owner(&receipt)? {
            match_owner(&owner, workspace, recipe)?;
            owner
        } else {
            if stdfs::symlink_metadata(&destination).is_ok() {
                return Err(invalid("unowned workspace removal path; inspect manually"));
            }
            match stdfs::symlink_metadata(&workspace.path) {
                Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
                Err(error) => return Err(error.into()),
                Ok(_) => (),
            }
            self.verify(workspace, recipe)?;
            if policy == RemovalPolicy::RequireClean {
                clean(Path::new(&workspace.path), cancellation).await?;
            }
            let owner = read_owner(&Path::new(&workspace.path).join(".git/ev-owner.json"))?;
            let temporary = destination.with_extension(format!("receipt-{}", random_id(8)?));
            fs::replace(&temporary, &serde_json::to_vec(&owner)?)?;
            rename_no_replace(&temporary, &receipt)?;
            fs::sync(
                receipt
                    .parent()
                    .ok_or_else(|| invalid("receipt has no parent"))?,
            )?;
            owner
        };
        if stdfs::symlink_metadata(&workspace.path).is_ok() {
            self.verify(workspace, &owner.recipe)?;
            if policy == RemovalPolicy::RequireClean {
                clean(Path::new(&workspace.path), cancellation).await?;
            }
            cancellation_check(cancellation)?;
            rename_no_replace(Path::new(&workspace.path), &destination)?;
            fs::sync(&self.root.join("workspaces"))?;
            fs::sync(&self.root.join("staging"))?;
        }
        match stdfs::symlink_metadata(&destination) {
            Ok(_) => {
                plain_directory(&destination)?;
                stdfs::remove_dir_all(&destination)?;
                fs::sync(&self.root.join("staging"))
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error.into()),
        }
    }
}

/// The deterministic handle and labels of a definition's version volume.
fn version_spec(definition: &Definition, commit: &str) -> Result<Spec> {
    if !valid_hex(commit, 40) {
        return Err(invalid("versions are full SHA-1 commits"));
    }
    let mut hash = Sha256::new();
    for value in [
        VOLUME,
        &definition.repository,
        &definition.base_branch,
        commit,
        RECIPE_POLICY,
    ] {
        hash.update(format!("{}:{value}", value.len()));
    }
    Ok(Spec {
        handle: hex(&hash.finalize()),
        labels: BTreeMap::from([
            ("resource".into(), "git".into()),
            ("repository".into(), definition.identity()),
            ("branch".into(), definition.base_branch.clone()),
            ("commit".into(), commit.into()),
        ]),
    })
}

fn matches_version(volume: &Volume, spec: &Spec) -> bool {
    volume.handle == spec.handle
        && spec
            .labels
            .iter()
            .all(|(key, value)| volume.labels.get(key) == Some(value))
}

/// The version volume of a commit if it already exists, without a fetch.
pub fn cached_version(
    volumes: &Volumes,
    definition: &Definition,
    commit: &str,
) -> Result<Option<Volume>> {
    volumes.get(&version_spec(definition, commit)?.handle)
}

/// Check out a commit in a fresh clone of the acquisition cache, on `branch`,
/// with `origin` pointing at the endpoint and its base at the commit.
async fn materialize(
    stage: &Path,
    endpoint: &str,
    branch: &str,
    base_ref: &str,
    commit: &str,
    cancellation: &CancellationToken,
) -> Result<()> {
    safe_admin(&stage.join(".git"), true)?;
    write_config(stage, endpoint)?;
    for args in [
        vec![
            "update-ref".to_owned(),
            format!("refs/heads/{branch}"),
            commit.to_owned(),
        ],
        vec![
            "symbolic-ref".to_owned(),
            "HEAD".to_owned(),
            format!("refs/heads/{branch}"),
        ],
        vec![
            "update-ref".to_owned(),
            format!(
                "refs/remotes/origin/{}",
                base_ref.trim_start_matches("refs/heads/")
            ),
            commit.to_owned(),
        ],
        vec![
            "fsck".to_owned(),
            "--full".to_owned(),
            "--no-reflogs".to_owned(),
        ],
    ] {
        let args = args.iter().map(String::as_str).collect::<Vec<_>>();
        run_git(stage, &args, true, cancellation).await?;
    }
    let tree = run_git_bytes(
        stage,
        &["ls-tree", "-r", "-z", "--full-tree", commit],
        true,
        cancellation,
    )
    .await?;
    check_tree(&tree, stage)?;
    run_git(
        stage,
        &["read-tree", "--reset", "-u", "HEAD"],
        true,
        cancellation,
    )
    .await?;
    Ok(())
}

/// Point a copied checkout's HEAD at a new branch at `commit`, leaving the
/// files and index alone.
pub async fn switch_branch(
    path: &Path,
    branch: &str,
    commit: &str,
    cancellation: &CancellationToken,
) -> Result<()> {
    safe_admin(&path.join(".git"), false)?;
    let reference = format!("refs/heads/{branch}");
    run_git(
        path,
        &["update-ref", &reference, commit, ""],
        true,
        cancellation,
    )
    .await?;
    run_git(
        path,
        &["symbolic-ref", "HEAD", &reference],
        true,
        cancellation,
    )
    .await?;
    Ok(())
}

pub fn recipe_key(workspace: &WorkspaceIntent, commit: &str) -> String {
    let mut hash = Sha256::new();
    for value in [
        MATERIALIZATION,
        "git",
        &workspace.endpoint,
        commit,
        "sha1",
        RECIPE_POLICY,
    ] {
        hash.update(format!("{}:{value}", value.len()));
    }
    hex(&hash.finalize())
}

async fn lock(path: &Path, cancellation: &CancellationToken) -> Result<File> {
    let file = fs::open_file(path, fs::OpenMode::ReadWriteCreate)?;
    loop {
        cancellation_check(cancellation)?;
        match file.try_lock() {
            Ok(()) => return Ok(file),
            Err(std::fs::TryLockError::WouldBlock) => {
                tokio::select! { () = cancellation.cancelled() => return Err(Error::Cancelled), () = tokio::time::sleep(Duration::from_millis(20)) => () }
            }
            Err(std::fs::TryLockError::Error(error)) => return Err(error.into()),
        }
    }
}

fn cancellation_check(cancellation: &CancellationToken) -> Result<()> {
    if cancellation.is_cancelled() {
        Err(Error::Cancelled)
    } else {
        Ok(())
    }
}
fn path_str(path: &Path) -> Result<&str> {
    path.to_str()
        .ok_or_else(|| invalid("managed path is not UTF-8"))
}
fn read_owner(path: &Path) -> Result<Owner> {
    Ok(serde_json::from_slice(&fs::read(path, 64 << 10)?)?)
}
fn optional_owner(path: &Path) -> Result<Option<Owner>> {
    match read_owner(path) {
        Ok(owner) => Ok(Some(owner)),
        Err(Error::Io(error)) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}
fn match_owner(owner: &Owner, workspace: &WorkspaceIntent, recipe: &str) -> Result<()> {
    if owner.kind != "workspace"
        || owner.id != workspace.id
        || owner.request != workspace.request_hash
        || owner.endpoint != workspace.endpoint
        || !valid_hex(&owner.commit, 40)
        || owner.recipe != recipe_key(workspace, &owner.commit)
        || owner.recipe != recipe
    {
        return Err(invalid("workspace ownership changed; inspect manually"));
    }
    Ok(())
}
fn plain_directory(path: &Path) -> Result<()> {
    if !stdfs::symlink_metadata(path)?.is_dir() {
        return Err(invalid(
            "managed path is not an owned directory; inspect it manually",
        ));
    }
    Ok(())
}
fn safe_admin(path: &Path, full: bool) -> Result<()> {
    for part in ["", "objects", "refs"] {
        plain_directory(&path.join(part))?;
    }
    for part in ["objects/info", "objects/pack"] {
        if path.join(part).try_exists()? {
            plain_directory(&path.join(part))?;
        }
    }
    let mut absent = vec![
        "commondir",
        "gitdir",
        "objects/info/alternates",
        "objects/info/http-alternates",
    ];
    if full {
        absent.extend(["shallow", "info/grafts", "refs/replace"]);
    }
    for part in absent {
        if stdfs::symlink_metadata(path.join(part)).is_ok() {
            return Err(invalid(
                "shared or partial Git administration is unsupported",
            ));
        }
    }
    if full {
        for entry in stdfs::read_dir(path.join("objects/pack"))? {
            if entry?.file_name().to_string_lossy().ends_with(".promisor") {
                return Err(invalid("partial Git history is unsupported"));
            }
        }
        let bytes = match fs::read(&path.join("packed-refs"), 64 << 20) {
            Ok(bytes) => bytes,
            Err(Error::Io(error)) if error.kind() == io::ErrorKind::NotFound => Vec::new(),
            Err(error) => return Err(error),
        };
        if String::from_utf8_lossy(&bytes).lines().any(|line| {
            line.split_once(' ')
                .is_some_and(|(_, name)| name.starts_with("refs/replace/"))
        }) {
            return Err(invalid("git replacement refs are unsupported"));
        }
    }
    Ok(())
}
fn fresh_stage(path: &Path) -> Result<()> {
    match stdfs::symlink_metadata(path) {
        Ok(_) => {
            let aside = path.with_extension(format!("abandoned-{}", random_id(8)?));
            rename_no_replace(path, &aside)?;
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => (),
        Err(error) => return Err(error.into()),
    }
    fs::private_dir(path)
}
fn rename_no_replace(source: &Path, destination: &Path) -> Result<()> {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        rustix::fs::renameat_with(
            rustix::fs::CWD,
            source,
            rustix::fs::CWD,
            destination,
            rustix::fs::RenameFlags::NOREPLACE,
        )
        .map_err(io::Error::from)?;
        Ok(())
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = (source, destination);
        Err(invalid(
            "managed workspace publication requires no-replace rename support on this platform",
        ))
    }
}
fn sync_tree(path: &Path) -> Result<()> {
    let metadata = stdfs::symlink_metadata(path)?;
    if metadata.is_dir() {
        for entry in stdfs::read_dir(path)? {
            sync_tree(&entry?.path())?;
        }
        fs::sync(path)?;
    } else if metadata.is_file() {
        fs::sync(path)?;
    }
    Ok(())
}
fn publish(stage: &Path, destination: &Path) -> Result<()> {
    sync_tree(stage)?;
    rename_no_replace(stage, destination)?;
    fs::sync(
        stage
            .parent()
            .ok_or_else(|| invalid("stage has no parent"))?,
    )?;
    fs::sync(
        destination
            .parent()
            .ok_or_else(|| invalid("workspace has no parent"))?,
    )
}
fn write_config(path: &Path, endpoint: &str) -> Result<()> {
    fs::privatize(&path.join(".git/config"))?;
    let endpoint = endpoint.replace('\\', "\\\\").replace('"', "\\\"");
    let config = format!(
        "[core]\n repositoryformatversion = 0\n filemode = true\n bare = false\n logallrefupdates = true\n symlinks = true\n autocrlf = false\n attributesfile = /dev/null\n fsmonitor = false\n[gc]\n auto = 0\n[maintenance]\n auto = false\n[remote \"origin\"]\n url = \"{endpoint}\"\n fetch = +refs/heads/*:refs/remotes/origin/*\n"
    );
    fs::replace(&path.join(".git/config"), config.as_bytes())
}
fn check_tree(tree: &[u8], stage: &Path) -> Result<()> {
    let probe = stage.join(".git/CaseProbe");
    stdfs::write(&probe, [])?;
    let insensitive = stage.join(".git/caseprobe").try_exists()?;
    stdfs::remove_file(probe)?;
    let mut folded = HashMap::new();
    for entry in tree
        .split(|byte| *byte == 0)
        .filter(|entry| !entry.is_empty())
    {
        let tab = entry
            .iter()
            .position(|byte| *byte == b'\t')
            .ok_or_else(|| invalid("invalid Git tree"))?;
        let (metadata, path) = (&entry[..tab], &entry[tab + 1..]);
        if metadata.starts_with(b"160000 ") {
            return Err(invalid("managed workspace trees cannot contain submodules"));
        }
        if insensitive {
            for index in path
                .iter()
                .enumerate()
                .filter_map(|(index, byte)| (*byte == b'/').then_some(index))
                .chain(std::iter::once(path.len()))
            {
                let part = &path[..index];
                let key = match std::str::from_utf8(part) {
                    Ok(part) => part.to_lowercase().into_bytes(),
                    Err(_) => part.to_ascii_lowercase(),
                };
                if let Some(previous) = folded.insert(key, part)
                    && previous != part
                {
                    return Err(invalid(
                        "the tree has paths that collide on this case-insensitive filesystem; use a case-sensitive volume",
                    ));
                }
            }
        }
    }
    Ok(())
}

async fn clean_files(path: &Path, cancellation: &CancellationToken) -> Result<()> {
    safe_admin(&path.join(".git"), true)?;
    let index = removal_git(path, &["ls-files", "-v", "-z"], cancellation).await?;
    if index
        .split(|byte| *byte == 0)
        .filter_map(|entry| entry.first())
        .any(|first| *first == b'S' || first.is_ascii_lowercase())
    {
        return Err(Error::Dirty(
            "index flags that may hide local changes".into(),
        ));
    }
    let status = removal_git(
        path,
        &[
            "status",
            "--porcelain=v1",
            "--untracked-files=all",
            "--ignored=matching",
            "--ignore-submodules=none",
        ],
        cancellation,
    )
    .await?;
    if !status.is_empty() {
        return Err(Error::Dirty(
            "the workspace has uncommitted files; confirm discard to remove it".into(),
        ));
    }
    Ok(())
}

/// Refuse automatic cleanup if anything in the volume is not a recorded,
/// independently verified Git checkout.
pub async fn clean_git_volume(
    path: &Path,
    inputs: &[ev_protocol::VolumeInput],
    cancellation: &CancellationToken,
) -> Result<()> {
    if inputs.is_empty()
        || inputs.iter().any(|input| {
            input.repository.is_empty()
                || !input.directory.is_empty()
                || !input.volume.is_empty()
                || Path::new(&input.name).file_name() != Some(std::ffi::OsStr::new(&input.name))
        })
    {
        return Err(Error::Dirty(
            "the volume does not contain only verified Git inputs".into(),
        ));
    }
    let mut seen = 0;
    for entry in stdfs::read_dir(path)? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(input) = inputs
            .iter()
            .find(|input| std::ffi::OsStr::new(&input.name) == name)
        else {
            return Err(Error::Dirty(
                "the volume has files outside its Git inputs".into(),
            ));
        };
        if !entry.file_type()?.is_dir() {
            return Err(Error::Dirty(
                "a Git input no longer names its checkout".into(),
            ));
        }
        clean_git_input(&entry.path(), &input.commit, cancellation).await?;
        seen += 1;
    }
    if seen != inputs.len() {
        return Err(Error::Dirty("a recorded Git input is missing".into()));
    }
    Ok(())
}

/// Prove that the only reachable history is already in the recorded input.
/// Do not trust mutable remote-tracking refs in the session's checkout.
async fn clean_git_input(
    path: &Path,
    commit: &str,
    cancellation: &CancellationToken,
) -> Result<()> {
    if !ev_protocol::is_lower_hex(commit, 40) {
        return Err(invalid("the Git input has no verified source commit"));
    }
    clean_files(path, cancellation).await?;
    verify_worktree_bytes(path, cancellation).await?;
    let commits = removal_git(
        path,
        &[
            "rev-list",
            "--max-count=1",
            "--all",
            "--reflog",
            "HEAD",
            "--not",
            commit,
        ],
        cancellation,
    )
    .await?;
    if commits.iter().any(|byte| !byte.is_ascii_whitespace()) {
        return Err(Error::Dirty(
            "the checkout has commits beyond the recorded input; confirm discard to remove it"
                .into(),
        ));
    }
    Ok(())
}

/// Verify tracked bytes independently of Git's stat cache and local filters.
async fn verify_worktree_bytes(path: &Path, cancellation: &CancellationToken) -> Result<()> {
    use rustix::fs::{Mode, OFlags, open};
    use std::path::Component;

    let tree = removal_git(
        path,
        &["ls-tree", "-r", "-z", "--full-tree", "HEAD"],
        cancellation,
    )
    .await?;
    let base = stdfs::canonicalize(path)?;
    let dirty = || Error::Dirty("working files do not match their committed blobs".into());
    let mut remaining = 512_u64 << 20;
    let mut buf = vec![0; 64 << 10];
    for entry in tree.split(|b| *b == 0).filter(|entry| !entry.is_empty()) {
        cancellation_check(cancellation)?;
        let tab = entry.iter().position(|b| *b == b'\t').ok_or_else(dirty)?;
        let (mode, hash) = if let Some(hash) = entry[..tab].strip_prefix(b"100644 blob ") {
            (false, hash)
        } else if let Some(hash) = entry[..tab].strip_prefix(b"100755 blob ") {
            (true, hash)
        } else {
            return Err(Error::Dirty(
                "cannot verify a non-regular tracked entry".into(),
            ));
        };
        let relative = Path::new(std::ffi::OsStr::from_bytes(&entry[tab + 1..]));
        if !relative
            .components()
            .all(|part| matches!(part, Component::Normal(_)))
        {
            return Err(dirty());
        }
        let file_path = base.join(relative);
        if stdfs::canonicalize(&file_path)? != file_path {
            return Err(dirty());
        }
        let mut file = File::from(
            open(
                &file_path,
                OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK,
                Mode::empty(),
            )
            .map_err(io::Error::from)?,
        );
        let metadata = file.metadata()?;
        if !metadata.is_file() || (metadata.permissions().mode() & 0o100 != 0) != mode {
            return Err(dirty());
        }
        let length = metadata.len();
        remaining = remaining.checked_sub(length).ok_or_else(|| {
            Error::Dirty("tracked files exceed the automatic verification limit".into())
        })?;
        let mut blob = sha1::Sha1::new();
        blob.update(format!("blob {length}\0"));
        let mut left = length;
        while left > 0 {
            cancellation_check(cancellation)?;
            let count = usize::try_from(left.min(buf.len() as u64)).expect("bounded buffer");
            file.read_exact(&mut buf[..count])?;
            blob.update(&buf[..count]);
            left -= count as u64;
        }
        if file.read(&mut buf[..1])? != 0 || hex(&blob.finalize()).as_bytes() != hash {
            return Err(dirty());
        }
    }
    Ok(())
}

async fn clean(path: &Path, cancellation: &CancellationToken) -> Result<()> {
    clean_files(path, cancellation).await?;
    let owner = read_owner(&path.join(".git/ev-owner.json"))?;
    let commits = removal_git(
        path,
        &[
            "rev-list",
            "--max-count=1",
            "--all",
            "--reflog",
            "HEAD",
            "--not",
            "--remotes",
            &owner.commit,
        ],
        cancellation,
    )
    .await?;
    if commits.iter().any(|byte| !byte.is_ascii_whitespace()) {
        return Err(Error::Dirty(
            "the workspace has unpushed commits; confirm discard to remove it".into(),
        ));
    }
    Ok(())
}

fn present(path: &Path) -> Result<bool> {
    match stdfs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error.into()),
    }
}

async fn removal_git(
    path: &Path,
    args: &[&str],
    cancellation: &CancellationToken,
) -> Result<Vec<u8>> {
    // inspect the exact tree we will delete, regardless of core.worktree, and
    // never permit a modified clone to fetch missing objects during inspection.
    let admin = format!("--git-dir={}", path.join(".git").display());
    let tree = format!("--work-tree={}", path.display());
    let mut exact = vec![admin.as_str(), tree.as_str(), "-c", "protocol.allow=never"];
    exact.extend_from_slice(args);
    run_git_bytes(path, &exact, true, cancellation).await
}

struct ProcessGroup(Option<u32>);
impl Drop for ProcessGroup {
    fn drop(&mut self) {
        if let Some(raw) = self.0
            && let Some(pid) = rustix::process::Pid::from_raw(raw.cast_signed())
        {
            let _ = rustix::process::kill_process_group(pid, rustix::process::Signal::KILL);
        }
    }
}
async fn run_git(
    directory: &Path,
    args: &[&str],
    fixed: bool,
    cancellation: &CancellationToken,
) -> Result<String> {
    String::from_utf8(run_git_bytes(directory, args, fixed, cancellation).await?)
        .map_err(|_| invalid("Git output is not UTF-8"))
}

async fn run_git_bytes(
    directory: &Path,
    args: &[&str],
    fixed: bool,
    cancellation: &CancellationToken,
) -> Result<Vec<u8>> {
    cancellation_check(cancellation)?;
    let mut command = Command::new("git");
    command
        .current_dir(directory)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    command.as_std_mut().process_group(0);
    for (name, _) in
        std::env::vars_os().filter(|(name, _)| name.as_encoded_bytes().starts_with(b"GIT_"))
    {
        command.env_remove(name);
    }
    command.env("GIT_TERMINAL_PROMPT", "0");
    command.args([
        "-c",
        "core.hooksPath=/dev/null",
        "-c",
        "core.fsmonitor=false",
        "-c",
        "http.followRedirects=false",
        "-c",
        "gc.auto=0",
        "-c",
        "maintenance.auto=false",
    ]);
    if fixed {
        command
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_ATTR_NOSYSTEM", "1")
            .env("GIT_NO_REPLACE_OBJECTS", "1")
            .env("GIT_NO_LAZY_FETCH", "1")
            .env("GIT_OPTIONAL_LOCKS", "0");
        command.args([
            "-c",
            "core.attributesFile=/dev/null",
            "-c",
            "core.autocrlf=false",
            "-c",
            "core.symlinks=true",
            "-c",
            "core.filemode=true",
            "-c",
            "core.ignorecase=false",
            "-c",
            "core.protectHFS=true",
            "-c",
            "core.protectNTFS=true",
        ]);
    }
    command.args(args);
    let mut child = command.spawn()?;
    let mut group = ProcessGroup(Some(
        child
            .id()
            .ok_or_else(|| invalid("Git subprocess has no process ID"))?,
    ));
    let output = child
        .stdout
        .take()
        .ok_or_else(|| invalid("Git subprocess has no output pipe"))?;
    let mut bytes = Vec::new();
    let complete = async {
        let read = async {
            output.take((64 << 20) + 1).read_to_end(&mut bytes).await?;
            if bytes.len() > 64 << 20 {
                return Err(io::Error::other("Git output exceeds its size limit"));
            }
            Ok(())
        };
        let (status, ()) = tokio::try_join!(child.wait(), read)?;
        if !status.success() {
            return Err(invalid(
                "Git operation failed; check repository access and state",
            ));
        }
        Ok(())
    };
    let result = tokio::select! { () = cancellation.cancelled() => Err(Error::Cancelled), result = complete => result };
    if result.is_err() {
        drop(group);
        let _ = child.kill().await;
        let _ = child.wait().await;
    } else {
        group.0 = None;
    }
    result?;
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write as _;

    fn git(path: &Path, args: &[&str], input: Option<&[u8]>) -> String {
        let mut child = std::process::Command::new("git")
            .current_dir(path)
            .args(args)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_AUTHOR_NAME", "Fixture")
            .env("GIT_AUTHOR_EMAIL", "fixture@example.invalid")
            .env("GIT_COMMITTER_NAME", "Fixture")
            .env("GIT_COMMITTER_EMAIL", "fixture@example.invalid")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(input.unwrap_or_default())
            .unwrap();
        let output = child.wait_with_output().unwrap();
        assert!(output.status.success(), "{output:?}");
        String::from_utf8(output.stdout).unwrap().trim().into()
    }

    #[tokio::test]
    async fn git_input_cleanup_requires_known_files_and_history() {
        let dir = tempfile::tempdir().unwrap();
        let checkout = dir.path().join("code");
        stdfs::create_dir(&checkout).unwrap();
        let path = checkout.as_path();
        git(path, &["init", "-b", "main"], None);
        stdfs::write(path.join("README"), b"original\n").unwrap();
        stdfs::write(path.join(".gitignore"), b"build\n").unwrap();
        git(path, &["add", "README", ".gitignore"], None);
        git(path, &["commit", "-m", "source"], None);
        let source = git(path, &["rev-parse", "HEAD"], None);
        let cancellation = CancellationToken::new();
        let inputs = [ev_protocol::VolumeInput {
            name: "code".into(),
            repository: "fixture".into(),
            commit: source.clone(),
            ..Default::default()
        }];
        clean_git_volume(dir.path(), &inputs, &cancellation)
            .await
            .unwrap();
        let extra = dir.path().join("notes");
        stdfs::write(&extra, b"outside the checkout").unwrap();
        assert!(matches!(
            clean_git_volume(dir.path(), &inputs, &cancellation).await,
            Err(Error::Dirty(_))
        ));
        stdfs::remove_file(extra).unwrap();
        let readme = path.join("README");
        let old_time = std::time::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        let touch = |p: &Path| {
            File::options()
                .write(true)
                .open(p)
                .unwrap()
                .set_modified(old_time)
                .unwrap()
        };
        touch(&readme);
        git(path, &["config", "core.trustctime", "false"], None);
        git(path, &["update-index", "--refresh"], None);
        stdfs::write(&readme, b"modified\n").unwrap();
        touch(&readme);
        clean_files(path, &cancellation)
            .await
            .expect("Git's stat cache hides the change");
        assert!(matches!(
            clean_git_volume(dir.path(), &inputs, &cancellation).await,
            Err(Error::Dirty(_))
        ));
        stdfs::write(&readme, b"original\n").unwrap();
        stdfs::write(path.join("build"), b"ignored output").unwrap();
        assert!(matches!(
            clean_git_input(path, &source, &cancellation).await,
            Err(Error::Dirty(_))
        ));
        stdfs::remove_file(path.join("build")).unwrap();
        git(
            path,
            &["update-index", "--assume-unchanged", "README"],
            None,
        );
        assert!(matches!(
            clean_git_input(path, &source, &cancellation).await,
            Err(Error::Dirty(_))
        ));
        git(
            path,
            &["update-index", "--no-assume-unchanged", "README"],
            None,
        );
        git(path, &["commit", "--allow-empty", "-m", "local"], None);
        git(
            path,
            &["update-ref", "refs/remotes/origin/main", "HEAD"],
            None,
        );
        assert!(matches!(
            clean_git_input(path, &source, &cancellation).await,
            Err(Error::Dirty(_))
        ));
        git(path, &["reset", "--hard", &source], None);
        git(
            path,
            &["update-ref", "-d", "refs/remotes/origin/main"],
            None,
        );
        assert!(matches!(
            clean_git_input(path, &source, &cancellation).await,
            Err(Error::Dirty(_))
        ));
    }

    #[tokio::test]
    async fn verifying_an_existing_workspace_syncs_nothing() {
        let private = || {
            tempfile::Builder::new()
                .permissions(stdfs::Permissions::from_mode(0o700))
                .tempdir()
                .unwrap()
        };
        let (source, state) = (private(), private());
        git(source.path(), &["init", "-b", "main"], None);
        let blob = git(
            source.path(),
            &["hash-object", "-w", "--stdin"],
            Some(b"hi\n"),
        );
        let tree = format!("100644 blob {blob}\tREADME\n");
        let tree = git(source.path(), &["mktree"], Some(tree.as_bytes()));
        let commit = git(
            source.path(),
            &["commit-tree", &tree, "-m", "fixture"],
            None,
        );
        git(
            source.path(),
            &["update-ref", "refs/heads/main", &commit],
            None,
        );
        let provisioner = Provisioner::new(state.path()).unwrap();
        let definition = Definition {
            repository: source.path().to_str().unwrap().into(),
            base_branch: "main".into(),
        };
        let intent = provisioner
            .intent(&"a".repeat(32), "ev", &definition, &"b".repeat(64), None)
            .unwrap();
        let cancellation = CancellationToken::new();
        let commit = provisioner.select(&intent, &cancellation).await.unwrap();
        let recipe = recipe_key(&intent, &commit);
        provisioner
            .checkout(&intent, &commit, &recipe, &cancellation)
            .await
            .unwrap();
        let synced = || fs::SYNCED.with(std::cell::RefCell::take);
        synced();
        Provisioner::new(state.path()).unwrap();
        assert!(!synced().is_empty(), "preparing a root syncs it");
        let existing = Provisioner::existing(state.path()).unwrap();
        existing.verify(&intent, &recipe).unwrap();
        let mut wrong = intent.clone();
        wrong.id = "c".repeat(32);
        assert!(existing.verify(&wrong, &recipe).is_err());
        assert_eq!(synced(), [] as [PathBuf; 0]);
        assert!(Provisioner::existing(state.path().join("missing")).is_err());
    }

    #[test]
    fn a_symlinked_root_is_refused_when_opened_as_when_prepared() {
        let base = tempfile::Builder::new()
            .permissions(stdfs::Permissions::from_mode(0o700))
            .tempdir()
            .unwrap();
        let (root, link) = (base.path().join("root"), base.path().join("link"));
        Provisioner::new(&root).unwrap();
        std::os::unix::fs::symlink(&root, &link).unwrap();
        assert!(Provisioner::new(&link).is_err());
        assert!(Provisioner::existing(&link).is_err());
        assert_eq!(
            Provisioner::existing(&root).unwrap().root(),
            stdfs::canonicalize(&root).unwrap()
        );
    }
}
