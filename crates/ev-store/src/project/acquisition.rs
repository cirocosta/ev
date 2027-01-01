mod fetch;

use super::Definition;
use crate::volume::{Spec, Stage, Volume, Volumes};
use crate::{Error, Result, fs, hex, invalid, random_id, valid_hex};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashMap},
    fs::{self as stdfs, File},
    io::{self, Read as _, Seek as _},
    os::unix::{fs::symlink, process::CommandExt},
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tokio::{io::AsyncReadExt, process::Command};
use tokio_util::sync::CancellationToken;

const VOLUME: &str = "git-volume-v1";
const RECIPE_POLICY: &str =
    "sha1;full-ancestry;raw-blobs;no-conversions;no-gitlinks;private-admin;v1";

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
        fs::private_dir(&root.join("repositories"))?;
        fs::sync(&root)?;
        if let Some(parent) = root.parent() {
            fs::sync(parent)?;
        }
        Ok(Self { root })
    }
    fn cache(&self, endpoint_hash: &str) -> PathBuf {
        self.root
            .join("repositories")
            .join(format!("{endpoint_hash}.git"))
    }
    /// Resolve the remote's symbolic HEAD, not the acquisition cache's HEAD:
    /// its branch, and the commit it is at when that is a SHA-1.
    pub async fn default_branch(
        &self,
        repository: &str,
        cancellation: &CancellationToken,
    ) -> Result<(String, Option<String>)> {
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
            GitConfig::User,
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
        let tip = output
            .lines()
            .filter_map(|line| line.strip_suffix("\tHEAD"))
            .find(|tip| valid_hex(tip, 40));
        Ok((branch.to_owned(), tip.map(str::to_owned)))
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
            &[(
                &format!("refs/heads/{}", definition.base_branch),
                &definition.base_branch,
            )],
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
            GitConfig::Isolated,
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
        let _lock = lock(&cache, cancellation).await?;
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
        let result = run_git(&self.root, &config, GitConfig::User, cancellation).await;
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
        let effective_url = run_git(&self.root, &url_args, GitConfig::User, cancellation).await;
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
            run_git(&self.root, &args, GitConfig::User, cancellation),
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
    /// branch `pull/NUMBER`; see [`Self::pull_definition`]. The same fetch
    /// brings the branch of `base`, a definition of that repository.
    pub async fn resolve_pull(
        &self,
        base: &Definition,
        number: u64,
        cancellation: &CancellationToken,
    ) -> Result<String> {
        base.validate_source()?;
        self.fetch(
            &base.repository,
            &base.endpoint_hash(),
            &[
                (
                    &format!("refs/pull/{number}/head"),
                    &format!("pull/{number}"),
                ),
                (
                    &format!("refs/heads/{}", base.base_branch),
                    &base.base_branch,
                ),
            ],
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
        let _lock = lock(&cache, cancellation).await?;
        safe_admin(&cache, true)?;
        Ok(run_git(
            &cache,
            &["cat-file", "-e", &format!("{commit}^{{commit}}")],
            GitConfig::Isolated,
            cancellation,
        )
        .await
        .is_ok())
    }

    /// Fetch each of `selections`, a ref of the endpoint and the branch of
    /// `origin` that follows it here, and return the first one's commit.
    async fn fetch(
        &self,
        endpoint: &str,
        endpoint_hash: &str,
        selections: &[(&str, &str)],
        cancellation: &CancellationToken,
    ) -> Result<String> {
        let cache = self.cache(endpoint_hash);
        let (_lock, previous) = lock(&cache, cancellation).await?;
        self.ensure_repository(endpoint, endpoint_hash, cancellation)
            .await?;
        if let Some(previous) = previous {
            previous.clean(&cache)?;
        }
        let refspecs = selections
            .iter()
            .map(|(from, branch)| format!("+{from}:{}", cache_ref(branch)))
            .collect::<Vec<_>>();
        let mut args = vec![
            // every object is checked once, as it enters the cache, so a
            // checkout need not read the whole history again.
            "-c",
            "fetch.fsckObjects=true",
            // this check fails on what git fsck only warns of. Old
            // repositories have these, and they do no harm.
            "-c",
            "fetch.fsck.zeroPaddedFilemode=warn",
            "-c",
            "fetch.fsck.nulInCommit=warn",
            "-c",
            "fetch.fsck.largePathname=warn",
            "fetch",
            "--no-tags",
            "--no-recurse-submodules",
            endpoint,
        ];
        args.extend(refspecs.iter().map(String::as_str));
        cancellation_check(cancellation)?;
        let start = fetch::Start {
            cache: &cache,
            selections,
        };
        let command = git_command(start.command()?, &cache, &args, GitConfig::User);
        if let Err(error) = collect_git_bytes(command, cancellation).await {
            // Keep the receipt if a helper is still exiting. The next fetch
            // can retry cleanup without hiding the original failure.
            if let Ok(Some(previous)) = fetch::pending(&cache) {
                let _ = previous.clean(&cache);
            }
            return Err(match error {
                Error::Cancelled => error,
                _ => invalid(format!("project fetch failed: {error}")),
            });
        }
        fetch::forget(&cache)?;
        let selected = run_git(
            &cache,
            &[
                "rev-parse",
                "--verify",
                &format!("{}^{{commit}}", cache_ref(selections[0].1)),
            ],
            GitConfig::Isolated,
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
        // another session can hold this for a whole checkout: blocking on it
        // would keep both the cancellation and the caller's timeout waiting.
        let staged = loop {
            match volumes.stage_now(&spec)? {
                Some(Stage::Staged(staged)) => break staged,
                Some(Stage::Live(volume)) => return Ok(volume),
                None => lock_pause(cancellation).await?,
            }
        };
        let stage = staged.data();
        stdfs::remove_dir(&stage)?;
        {
            let cache = self.cache(&definition.endpoint_hash());
            let _cache_lock = lock(&cache, cancellation).await?;
            safe_admin(&cache, true)?;
            run_git(
                &cache,
                &["cat-file", "-e", &format!("{commit}^{{commit}}")],
                GitConfig::Isolated,
                cancellation,
            )
            .await
            .map_err(|_| invalid("the commit is not in the repository's fetched history"))?;
            // a cache can hold the commit and not the branch: ev used to
            // name its refs otherwise, and what those hold proves nothing.
            let base = cache_ref(&definition.base_branch);
            run_git(
                &cache,
                &["rev-parse", "--verify", &format!("{base}^{{commit}}")],
                GitConfig::Isolated,
                cancellation,
            )
            .await
            .map_err(|error| match error {
                Error::Cancelled => error,
                _ => invalid(format!(
                    "could not verify branch {} in the repository's cache, so the commit cannot be shown to be in its history",
                    definition.base_branch
                )),
            })?;
            run_git(
                &cache,
                &["merge-base", "--is-ancestor", commit, &base],
                GitConfig::Isolated,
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
                GitConfig::Isolated,
                cancellation,
            )
            .await?;
        }
        materialize(
            &stage,
            &definition.repository,
            &definition.base_branch,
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
                    GitConfig::Isolated,
                    cancellation,
                )
                .await?;
                let managed = run_git(
                    &cache,
                    &["config", "--local", "--get", "ev.managed"],
                    GitConfig::Isolated,
                    cancellation,
                )
                .await?;
                let origin = run_git(
                    &cache,
                    &["config", "--local", "--get", "remote.origin.url"],
                    GitConfig::Isolated,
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
                    GitConfig::Isolated,
                    cancellation,
                )
                .await?;
                run_git(
                    &stage,
                    &["config", "remote.origin.url", endpoint],
                    GitConfig::Isolated,
                    cancellation,
                )
                .await?;
                run_git(
                    &stage,
                    &["config", "ev.managed", "1"],
                    GitConfig::Isolated,
                    cancellation,
                )
                .await?;
                publish(&stage, &cache)
            }
            Err(error) => Err(error.into()),
        }
    }
}

/// The cache's ref for a branch of the endpoint. Git cannot keep `a` beside
/// `a/b`, and the cache may still hold `a` long after the endpoint replaced
/// it, so the name is a hash.
fn cache_ref(branch: &str) -> String {
    format!("refs/ev/{}", ref_hash(branch))
}

fn ref_hash(branch: &str) -> String {
    hex(&Sha256::digest(branch.as_bytes()))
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
            format!("refs/remotes/origin/{branch}"),
            commit.to_owned(),
        ],
        vec![
            // the fetch checked the objects themselves; this finds missing ones.
            "fsck".to_owned(),
            "--connectivity-only".to_owned(),
            "--no-reflogs".to_owned(),
        ],
    ] {
        let args = args.iter().map(String::as_str).collect::<Vec<_>>();
        run_git(stage, &args, GitConfig::Isolated, cancellation).await?;
    }
    let tree = run_git_bytes(
        stage,
        &["ls-tree", "-r", "-z", "--full-tree", commit],
        GitConfig::Isolated,
        cancellation,
    )
    .await?;
    check_tree(&tree, stage)?;
    run_git(
        stage,
        &["read-tree", "--reset", "-u", "HEAD"],
        GitConfig::Isolated,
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
        GitConfig::Isolated,
        cancellation,
    )
    .await?;
    run_git(
        path,
        &["symbolic-ref", "HEAD", &reference],
        GitConfig::Isolated,
        cancellation,
    )
    .await?;
    Ok(())
}

async fn lock(
    cache: &Path,
    cancellation: &CancellationToken,
) -> Result<(File, Option<fetch::Pending>)> {
    let file = fs::open_file(&cache.with_extension("lock"), fs::OpenMode::ReadWriteCreate)?;
    loop {
        cancellation_check(cancellation)?;
        match file.try_lock() {
            Ok(()) => return Ok((file, fetch::pending(cache)?)),
            Err(std::fs::TryLockError::WouldBlock) => lock_pause(cancellation).await?,
            Err(std::fs::TryLockError::Error(error)) => return Err(error.into()),
        }
    }
}

/// The wait before a held lock is tried again.
async fn lock_pause(cancellation: &CancellationToken) -> Result<()> {
    tokio::select! {
        () = cancellation.cancelled() => Err(Error::Cancelled),
        () = tokio::time::sleep(Duration::from_millis(20)) => Ok(()),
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
    for part in ["objects/info", "objects/pack", "refs/ev"] {
        match stdfs::symlink_metadata(path.join(part)) {
            Ok(meta) if meta.is_dir() => (),
            Ok(_) => return Err(invalid("unexpected Git administration entry")),
            Err(e) if e.kind() == io::ErrorKind::NotFound => (),
            Err(e) => return Err(e.into()),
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
fn publish(stage: &Path, destination: &Path) -> Result<()> {
    fs::sync_tree(stage)?;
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
/// The Git configuration that a command reads.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum GitConfig {
    /// Only the repository's own, so its result is the same on every machine.
    Isolated,
    /// The user's too, which holds the credentials and rewrites of a remote
    /// and the files that they always ignore.
    User,
}

async fn run_git(
    directory: &Path,
    args: &[&str],
    config: GitConfig,
    cancellation: &CancellationToken,
) -> Result<String> {
    String::from_utf8(run_git_bytes(directory, args, config, cancellation).await?)
        .map_err(|_| invalid("Git output is not UTF-8"))
}

pub(crate) async fn run_git_bytes(
    directory: &Path,
    args: &[&str],
    config: GitConfig,
    cancellation: &CancellationToken,
) -> Result<Vec<u8>> {
    cancellation_check(cancellation)?;
    let mut command = Command::new("git");
    command.stdin(Stdio::null());
    collect_git_bytes(git_command(command, directory, args, config), cancellation).await
}

fn git_command(
    mut command: Command,
    directory: &Path,
    args: &[&str],
    config: GitConfig,
) -> Command {
    command
        .current_dir(directory)
        .stdout(Stdio::piped())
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
    if config == GitConfig::Isolated {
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
    command
}

async fn collect_git_bytes(
    mut command: Command,
    cancellation: &CancellationToken,
) -> Result<Vec<u8>> {
    // a file and not a pipe: an ssh connection that git leaves open for the
    // next command would hold the pipe, and this would wait for it
    let mut errors = tempfile::tempfile()?;
    let mut child = command.stderr(errors.try_clone()?).spawn()?;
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
            return Err(invalid(match last_error(&mut errors) {
                Some(why) => format!("Git operation failed: {why}"),
                None => "Git operation failed; check repository access and state".into(),
            }));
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

/// Why git failed, in its own words: the last `fatal:` or `error:` line it
/// wrote, without the credentials a URL in it may hold.
fn last_error(errors: &mut File) -> Option<String> {
    const TAIL: u64 = 8 << 10;
    let end = errors.seek(io::SeekFrom::End(0)).ok()?;
    errors
        .seek(io::SeekFrom::Start(end.saturating_sub(TAIL)))
        .ok()?;
    let mut tail = Vec::new();
    errors.take(TAIL).read_to_end(&mut tail).ok()?;
    let tail = String::from_utf8_lossy(&tail);
    let line = tail.lines().rev().find_map(|line| {
        line.strip_prefix("fatal: ")
            .or_else(|| line.strip_prefix("error: "))
    })?;
    let mut parts = line.split("://");
    let mut shown = parts.next()?.to_owned();
    for part in parts {
        let host = part.find(['/', '\'', '"', ' ']).unwrap_or(part.len());
        let start = part[..host].rfind('@').map_or(0, |at| at + 1);
        shown.push_str("://");
        shown.push_str(&part[start..]);
    }
    Some(shown.chars().take(400).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write as _;
    use std::os::unix::fs::PermissionsExt as _;

    #[tokio::test]
    async fn cancelling_git_reaps_the_child_before_returning() {
        use rustix::process::{Pid, WaitOptions, waitpid};

        let root = tempfile::tempdir().unwrap();
        let cancellation = CancellationToken::new();
        let mut command = Command::new("sh");
        command
            .current_dir(root.path())
            .args(["-c", "echo $$ > pid; exec sleep 60"])
            .stdout(Stdio::piped())
            .kill_on_drop(true);
        command.as_std_mut().process_group(0);
        let child = tokio::spawn({
            let cancellation = cancellation.clone();
            async move { collect_git_bytes(command, &cancellation).await }
        });
        let deadline = std::time::Duration::from_secs(5);
        let pid = tokio::time::timeout(deadline, async {
            loop {
                if let Some(pid) = stdfs::read_to_string(root.path().join("pid"))
                    .ok()
                    .and_then(|text| text.trim().parse().ok())
                    .and_then(Pid::from_raw)
                {
                    break pid;
                }
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
        })
        .await;
        cancellation.cancel();
        let result = tokio::time::timeout(deadline, child)
            .await
            .unwrap()
            .unwrap();
        assert!(matches!(result, Err(Error::Cancelled)));
        assert!(matches!(
            waitpid(Some(pid.unwrap()), WaitOptions::NOHANG),
            Err(rustix::io::Errno::CHILD)
        ));
    }

    #[tokio::test]
    async fn a_failed_git_command_says_why_without_credentials() {
        let failed = async |script: &str| {
            let mut command = Command::new("sh");
            command.args(["-c", script]).stdout(Stdio::piped());
            command.as_std_mut().process_group(0);
            let result = collect_git_bytes(command, &CancellationToken::new()).await;
            result.unwrap_err().to_string()
        };
        let why = "echo warning: slow >&2; echo \"fatal: cannot read 'https://me:secret@host/a?b@c'\" >&2; exit 128";
        assert_eq!(
            failed(why).await,
            "Git operation failed: cannot read 'https://host/a?b@c'"
        );
        // a helper that outlives git keeps its error output open
        let lingers = "sleep 60 >&- & echo fatal: gone >&2; exit 1";
        let answer = tokio::time::timeout(Duration::from_secs(5), failed(lingers)).await;
        assert_eq!(answer.unwrap(), "Git operation failed: gone");
        assert_eq!(
            failed("exit 1").await,
            "Git operation failed; check repository access and state"
        );
    }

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

    /// A repository on `main` whose only commit is `commit`'s bytes, given
    /// its tree, written without Git's own checks.
    fn literal_repository(path: &Path, commit: impl FnOnce(&str) -> String) -> String {
        git(path, &["init", "-b", "main"], None);
        let blob = git(path, &["hash-object", "-w", "--stdin"], Some(b"hi\n"));
        let tree = format!("100644 blob {blob}\tREADME\n");
        let tree = git(path, &["mktree"], Some(tree.as_bytes()));
        let literal = [
            "hash-object",
            "-t",
            "commit",
            "--literally",
            "-w",
            "--stdin",
        ];
        let commit = git(path, &literal, Some(commit(&tree).as_bytes()));
        git(path, &["update-ref", "refs/heads/main", &commit], None);
        blob
    }

    fn private_directory() -> tempfile::TempDir {
        tempfile::Builder::new()
            .permissions(stdfs::Permissions::from_mode(0o700))
            .tempdir()
            .unwrap()
    }

    async fn wait_for_fetch_writers(cache: &Path) {
        tokio::time::timeout(Duration::from_secs(5), async {
            while matches!(fetch::pending(cache), Err(Error::Conflict(_))) {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn a_fetch_refuses_malformed_objects() {
        let (source, state) = (private_directory(), private_directory());
        literal_repository(source.path(), |tree| {
            format!("tree {tree}\nauthor nobody\ncommitter nobody\n\nbad\n")
        });
        let provisioner = Provisioner::new(state.path()).unwrap();
        let definition = Definition {
            repository: source.path().to_str().unwrap().into(),
            base_branch: "main".into(),
        };
        let cancel = CancellationToken::new();
        let fetched = provisioner.resolve(&definition, &cancel).await;
        assert!(matches!(fetched, Err(Error::Invalid(_))), "{fetched:?}");

        // Git can report the failure while a helper still holds the lock.
        // A retry against a repaired branch must discard the rejected pack.
        let cache = provisioner.cache(&definition.endpoint_hash());
        wait_for_fetch_writers(&cache).await;
        let rejected = stdfs::read_dir(cache.join("objects/pack"))
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect::<Vec<_>>();
        let path = source.path();
        let bad = git(path, &["rev-parse", "main"], None);
        git(path, &["update-ref", "-d", "refs/heads/main"], None);
        git(path, &["commit", "--allow-empty", "-m", "fixed"], None);
        let tip = git(path, &["rev-parse", "main"], None);
        assert_eq!(
            provisioner.resolve(&definition, &cancel).await.unwrap(),
            tip
        );
        assert!(rejected.iter().all(|pack| !pack.exists()), "{rejected:?}");
        assert!(
            !provisioner
                .contains(&definition.repository, &bad, &cancel)
                .await
                .unwrap()
        );
    }

    #[tokio::test]
    async fn a_fetch_never_follows_a_replaced_ref_directory() {
        let (source, state, outside) = (
            private_directory(),
            private_directory(),
            private_directory(),
        );
        git(source.path(), &["init", "-b", "main"], None);
        git(
            source.path(),
            &["commit", "--allow-empty", "-m", "one"],
            None,
        );
        let provisioner = Provisioner::new(state.path()).unwrap();
        let definition = Definition {
            repository: source.path().to_str().unwrap().into(),
            base_branch: "main".into(),
        };
        let cancel = CancellationToken::new();
        provisioner.resolve(&definition, &cancel).await.unwrap();
        let cache = provisioner.cache(&definition.endpoint_hash());
        let start = fetch::Start {
            cache: &cache,
            selections: &[("refs/heads/main", "main")],
        };
        drop(start.record().unwrap());
        let refs = cache.join("refs/ev");
        stdfs::rename(&refs, cache.join("saved")).unwrap();
        symlink(outside.path(), &refs).unwrap();
        let lock = cache.join(cache_ref("main")).with_extension("lock");
        let sentinel = outside.path().join(lock.file_name().unwrap());
        stdfs::write(&sentinel, "keep").unwrap();
        let result = provisioner.resolve(&definition, &cancel).await;
        assert!(sentinel.exists());
        assert!(result.is_err());
        stdfs::remove_file(&refs).unwrap();
        stdfs::create_dir(&refs).unwrap();
        stdfs::write(&lock, "replacement").unwrap();
        assert!(matches!(
            provisioner.resolve(&definition, &cancel).await,
            Err(Error::Conflict(_))
        ));
        assert_eq!(stdfs::read_to_string(lock).unwrap(), "replacement");
    }

    #[tokio::test]
    async fn an_earlier_versions_fetch_is_left_alone_until_its_group_is_gone() {
        let (source, state) = (private_directory(), private_directory());
        git(source.path(), &["init", "-b", "main"], None);
        let commit = ["commit", "--allow-empty", "-m", "one"];
        git(source.path(), &commit, None);
        let provisioner = Provisioner::new(state.path()).unwrap();
        let definition = Definition {
            repository: source.path().to_str().unwrap().into(),
            base_branch: "main".into(),
        };
        let cancel = CancellationToken::new();
        provisioner.resolve(&definition, &cancel).await.unwrap();
        let cache = provisioner.cache(&definition.endpoint_hash());
        let start = fetch::Start {
            cache: &cache,
            selections: &[("refs/heads/main", "main")],
        };
        drop(start.record().unwrap());
        // Git holds no lock on a record that names its process group instead.
        let mut writer = Command::new("sleep");
        writer.arg("30").kill_on_drop(true);
        writer.as_std_mut().process_group(0);
        let mut writer = writer.spawn().unwrap();
        let record = cache.with_extension("fetch");
        let mut saved: serde_json::Value =
            serde_json::from_slice(&stdfs::read(&record).unwrap()).unwrap();
        assert!(saved.get("group").is_none());
        let left = cache.join(cache_ref("main")).with_extension("lock");
        fs::replace(&left, b"keep").unwrap();
        let mut both = saved.clone();
        both["group"] = writer.id().unwrap().into();
        saved.as_object_mut().unwrap().remove("writer_lock");
        let mut null = saved.clone();
        null["group"] = serde_json::Value::Null;
        for ambiguous in [&saved, &null, &both] {
            let bytes = serde_json::to_vec(ambiguous).unwrap();
            fs::replace(&record, &bytes).unwrap();
            let refused = provisioner.resolve(&definition, &cancel).await;
            assert!(matches!(refused, Err(Error::Invalid(_))), "{refused:?}");
            assert_eq!(stdfs::read(&left).unwrap(), b"keep");
            assert_eq!(stdfs::read(&record).unwrap(), bytes);
        }
        saved["group"] = writer.id().unwrap().into();
        let saved = serde_json::to_vec(&saved).unwrap();
        fs::replace(&record, &saved).unwrap();
        let refused = provisioner.resolve(&definition, &cancel).await;
        assert!(matches!(refused, Err(Error::Conflict(_))), "{refused:?}");
        assert!(left.exists());
        assert_eq!(stdfs::read(&record).unwrap(), saved);
        writer.kill().await.unwrap();
        provisioner.resolve(&definition, &cancel).await.unwrap();
        assert!(!left.exists() && !record.exists());
    }

    async fn orphan_pack_writer(
        cache: &Path,
        unrelated: &[PathBuf],
    ) -> (ProcessGroup, io::PipeWriter, PathBuf) {
        // Use the production launcher. Git starts a child for the alias.
        // Feed that child through stderr so stdin carries the real lock.
        let start = fetch::Start {
            cache,
            selections: &[("refs/heads/main", "main")],
        };
        let (input, mut feed) = io::pipe().unwrap();
        let args = [
            "-c",
            "alias.held=!exec git index-pack --stdin <&2 2>/dev/null",
            "held",
        ];
        let mut leader = git_command(start.command().unwrap(), cache, &args, GitConfig::Isolated)
            .stderr(input)
            .spawn()
            .unwrap();
        let group = ProcessGroup(leader.id());
        // A valid header followed by one unfinished object keeps index-pack alive.
        feed.write_all(b"PACK\0\0\0\x02\0\0\0\x01").unwrap();
        let pack = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                for entry in stdfs::read_dir(cache.join("objects/pack")).unwrap() {
                    let path = entry.unwrap().path();
                    if !unrelated.contains(&path)
                        && path
                            .file_name()
                            .unwrap()
                            .to_string_lossy()
                            .starts_with("tmp_pack_")
                    {
                        return path;
                    }
                }
                assert!(leader.try_wait().unwrap().is_none());
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        leader.kill().await.unwrap();
        (group, feed, pack)
    }

    #[tokio::test]
    async fn a_killed_fetch_leaves_nothing_in_the_way() {
        let (source, state) = (private_directory(), private_directory());
        git(source.path(), &["init", "-b", "main"], None);
        let commit = ["commit", "--allow-empty", "-m"];
        git(source.path(), &[&commit[..], &["one"]].concat(), None);
        let provisioner = Provisioner::new(state.path()).unwrap();
        let definition = Definition {
            repository: source.path().to_str().unwrap().into(),
            base_branch: "main".into(),
        };
        let cancellation = CancellationToken::new();
        provisioner
            .resolve(&definition, &cancellation)
            .await
            .unwrap();
        let cache = provisioner.cache(&definition.endpoint_hash());
        let unrelated = [
            cache.join("objects/pack/tmp_pack_abc123"),
            cache.join("objects/pack/tmp_other"),
            cache.join("refs/ev/unrelated.lock"),
            cache.join(cache_ref("another")).with_extension("lock"),
            cache.join("packed-refs.lock"),
        ];
        for path in &unrelated {
            stdfs::write(path, "keep").unwrap();
        }
        let lock = cache.join(cache_ref("main")).with_extension("lock");
        stdfs::write(&lock, "pre-existing").unwrap();
        assert!(
            provisioner
                .resolve(&definition, &cancellation)
                .await
                .is_err()
        );
        assert_eq!(stdfs::read_to_string(&lock).unwrap(), "pre-existing");
        assert!(!cache.with_extension("fetch").exists());
        stdfs::remove_file(&lock).unwrap();

        let (writer, feed, pack) = orphan_pack_writer(&cache, &unrelated).await;
        stdfs::File::create_new(&lock)
            .unwrap()
            .set_permissions(stdfs::Permissions::from_mode(0o600))
            .unwrap();
        let abandoned = [pack, lock];
        let busy = provisioner.resolve(&definition, &cancellation).await;
        assert!(matches!(busy, Err(Error::Conflict(_))), "{busy:?}");
        assert!(abandoned.iter().all(|path| path.exists()));
        drop(writer);
        wait_for_fetch_writers(&cache).await;
        drop(feed);
        git(source.path(), &[&commit[..], &["two"]].concat(), None);
        let tip = git(source.path(), &["rev-parse", "main"], None);
        let fetched = provisioner.resolve(&definition, &cancellation).await;
        assert_eq!(fetched.unwrap(), tip);
        for path in &unrelated {
            assert!(path.exists(), "{}", path.display());
        }
        for path in &abandoned {
            assert!(!path.exists(), "{}", path.display());
        }
    }

    #[tokio::test]
    async fn a_fetch_takes_what_git_only_warns_of() {
        let (source, state) = (private_directory(), private_directory());
        let path = source.path();
        git(path, &["init", "-b", "main"], None);
        let blob = git(path, &["hash-object", "-w", "--stdin"], Some(b"hi\n"));
        let empty = git(path, &["mktree"], Some(b""));
        // some old tools wrote a directory's mode with a leading zero.
        let mut tree = Vec::new();
        for (mode, name, object) in [("100644", "README", &blob), ("040000", "src", &empty)] {
            tree.extend_from_slice(format!("{mode} {name}\0").as_bytes());
            let byte = |at| u8::from_str_radix(&object[at..at + 2], 16).unwrap();
            tree.extend((0..object.len()).step_by(2).map(byte));
        }
        let literal = ["hash-object", "-t", "tree", "--literally", "-w", "--stdin"];
        let tree = git(path, &literal, Some(&tree));
        let commit = git(path, &["commit-tree", &tree, "-m", "old"], None);
        git(path, &["update-ref", "refs/heads/main", &commit], None);
        let provisioner = Provisioner::new(state.path()).unwrap();
        let definition = Definition {
            repository: path.to_str().unwrap().into(),
            base_branch: "main".into(),
        };
        let fetched = provisioner
            .resolve(&definition, &CancellationToken::new())
            .await;
        assert_eq!(fetched.unwrap(), commit);
    }

    #[tokio::test]
    async fn a_branch_may_take_the_place_of_a_deleted_one() {
        let (source, state) = (private_directory(), private_directory());
        let path = source.path();
        literal_repository(path, |tree| {
            let who = "Fixture <fixture@example.invalid> 1700000000 +0000";
            format!("tree {tree}\nauthor {who}\ncommitter {who}\n\nfirst\n")
        });
        let provisioner = Provisioner::new(state.path().join("projects")).unwrap();
        let volumes = Volumes::open(state.path().join("volumes")).unwrap();
        let cancellation = CancellationToken::new();
        let tree = |text: &str| {
            let blob = git(
                path,
                &["hash-object", "-w", "--stdin"],
                Some(text.as_bytes()),
            );
            let tree = format!("100644 blob {blob}\tREADME\n");
            git(path, &["mktree"], Some(tree.as_bytes()))
        };
        // git keeps no `topic` beside `topic/one`, in either order.
        for (branch, text) in [("topic", "1\n"), ("topic/one", "2\n"), ("topic", "3\n")] {
            let expected = git(
                path,
                &["commit-tree", &tree(text), "-p", "main", "-m", text],
                None,
            );
            git(path, &["branch", branch, &expected], None);
            let definition = Definition {
                repository: path.to_str().unwrap().into(),
                base_branch: branch.into(),
            };
            let commit = provisioner
                .resolve(&definition, &cancellation)
                .await
                .unwrap();
            assert_eq!(commit, expected);
            let volume = provisioner
                .version_volume(&volumes, &definition, &commit, &cancellation)
                .await
                .unwrap();
            let checkout = |args: &[&str]| git(&volume.path, args, None);
            assert_eq!(checkout(&["symbolic-ref", "--short", "HEAD"]), branch);
            assert_eq!(checkout(&["rev-parse", "HEAD"]), expected);
            assert_eq!(
                stdfs::read_to_string(volume.path.join("README")).unwrap(),
                text
            );
            // the cache still holds the deleted branch, and must not answer for it.
            git(path, &["branch", "-D", branch], None);
            let gone = provisioner.resolve(&definition, &cancellation).await;
            assert!(gone.is_err(), "{gone:?}");
        }
    }

    /// A cache from before `cache_ref` has the commit and the branch's old
    /// ref. Only a new fetch says what the branch holds now.
    #[tokio::test]
    async fn a_ref_of_an_older_cache_proves_no_history() {
        let (source, state) = (private_directory(), private_directory());
        let path = source.path();
        literal_repository(path, |tree| {
            let who = "Fixture <fixture@example.invalid> 1700000000 +0000";
            format!("tree {tree}\nauthor {who}\ncommitter {who}\n\nfirst\n")
        });
        let provisioner = Provisioner::new(state.path().join("projects")).unwrap();
        let volumes = Volumes::open(state.path().join("volumes")).unwrap();
        let cancellation = CancellationToken::new();
        let definition = Definition {
            repository: path.to_str().unwrap().into(),
            base_branch: "main".into(),
        };
        let commit = provisioner
            .resolve(&definition, &cancellation)
            .await
            .unwrap();
        let cache = provisioner.cache(&definition.endpoint_hash());
        let age = || {
            git(
                &cache,
                &["update-ref", "refs/remotes/origin/main", &commit],
                None,
            );
            git(&cache, &["update-ref", "-d", &cache_ref("main")], None);
        };
        let version = || provisioner.version_volume(&volumes, &definition, &commit, &cancellation);
        age();
        let error = version().await.unwrap_err().to_string();
        assert!(
            error.contains("could not verify branch main in the repository's cache"),
            "{error}"
        );
        assert_eq!(volumes.list().unwrap(), []);
        let staged = stdfs::read_dir(state.path().join("volumes/init")).unwrap();
        assert_eq!(staged.count(), 0);

        // another branch's commit is refused for what it is.
        let other = git(
            path,
            &["commit-tree", "main^{tree}", "-p", "main", "-m", "other"],
            None,
        );
        git(path, &["branch", "other", &other], None);
        for branch in ["other", "main"] {
            let definition = Definition {
                base_branch: branch.into(),
                ..definition.clone()
            };
            provisioner
                .resolve(&definition, &cancellation)
                .await
                .unwrap();
        }
        let error = provisioner
            .version_volume(&volumes, &definition, &other, &cancellation)
            .await
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("not in the history of branch main"),
            "{error}"
        );
        assert_eq!(volumes.list().unwrap(), []);

        // the fetch above answers for main, and a sealed version needs no ref.
        let volume = version().await.unwrap();
        age();
        assert_eq!(version().await.unwrap(), volume);
    }

    #[tokio::test]
    async fn a_checkout_refuses_a_cache_with_missing_objects() {
        let (source, state) = (private_directory(), private_directory());
        // the missing blob is in history only, so no checkout would read it.
        let lost = literal_repository(source.path(), |tree| {
            let who = "Fixture <fixture@example.invalid> 1700000000 +0000";
            format!("tree {tree}\nauthor {who}\ncommitter {who}\n\nfirst\n")
        });
        let blob = git(
            source.path(),
            &["hash-object", "-w", "--stdin"],
            Some(b"new\n"),
        );
        let tree = format!("100644 blob {blob}\tREADME\n");
        let tree = git(source.path(), &["mktree"], Some(tree.as_bytes()));
        let tip = git(
            source.path(),
            &["commit-tree", &tree, "-p", "main", "-m", "second"],
            None,
        );
        git(
            source.path(),
            &["update-ref", "refs/heads/main", &tip],
            None,
        );
        let provisioner = Provisioner::new(state.path().join("managed")).unwrap();
        let volumes = Volumes::open(state.path().join("volumes")).unwrap();
        let definition = Definition {
            repository: source.path().to_str().unwrap().into(),
            base_branch: "main".into(),
        };
        let cancellation = CancellationToken::new();
        let commit = provisioner
            .resolve(&definition, &cancellation)
            .await
            .unwrap();
        let cache = provisioner.cache(&definition.endpoint_hash());
        let object = cache.join("objects").join(&lost[..2]).join(&lost[2..]);
        if !object.exists() {
            for pack in stdfs::read_dir(cache.join("objects/pack")).unwrap() {
                let pack = pack.unwrap().path();
                if pack.extension().is_some_and(|kind| kind == "pack") {
                    let moved = state.path().join("moved.pack");
                    stdfs::rename(&pack, &moved).unwrap();
                    let bytes = stdfs::read(&moved).unwrap();
                    git(&cache, &["unpack-objects", "-q"], Some(&bytes));
                }
            }
        }
        stdfs::remove_file(&object).unwrap();
        let version = provisioner
            .version_volume(&volumes, &definition, &commit, &cancellation)
            .await;
        assert!(version.is_err(), "{version:?}");
    }

    #[test]
    fn waiting_for_another_checkout_of_a_version_can_be_cancelled() {
        let state = private_directory();
        let provisioner = Provisioner::new(state.path().join("managed")).unwrap();
        let volumes = Volumes::open(state.path().join("volumes")).unwrap();
        let definition = Definition {
            repository: "/nowhere".into(),
            base_branch: "main".into(),
        };
        let commit = "a".repeat(40);
        let spec = version_spec(&definition, &commit).unwrap();
        let Stage::Staged(first) = volumes.stage(&spec).unwrap() else {
            panic!("the version is new");
        };
        // the second session asks on a thread of its own: a wait that blocks
        // the runtime must fail this test, not hang it.
        let ask = |cancellation: CancellationToken| {
            let (provisioner, volumes) = (provisioner.clone(), volumes.clone());
            let (definition, commit) = (definition.clone(), commit.clone());
            let (sender, answer) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                let runtime = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .unwrap();
                let version =
                    provisioner.version_volume(&volumes, &definition, &commit, &cancellation);
                let _ = sender.send(runtime.block_on(version));
            });
            answer
        };
        let deadline = Duration::from_secs(5);
        let cancellation = CancellationToken::new();
        let stopped = ask(cancellation.clone());
        let waiting = stopped.recv_timeout(Duration::from_millis(100));
        assert!(waiting.is_err(), "the first session still prepares it");
        cancellation.cancel();
        assert!(matches!(
            stopped.recv_timeout(deadline),
            Ok(Err(Error::Cancelled))
        ));

        // a session that waits on gets what the first one published.
        let patient = ask(CancellationToken::new());
        assert!(patient.recv_timeout(Duration::from_millis(100)).is_err());
        let published = first.publish().unwrap();
        assert_eq!(
            patient.recv_timeout(deadline).unwrap().unwrap().handle,
            published.handle
        );
    }

    #[test]
    fn a_symlinked_acquisition_root_is_refused() {
        let base = private_directory();
        let (root, link) = (base.path().join("root"), base.path().join("link"));
        Provisioner::new(&root).unwrap();
        symlink(&root, &link).unwrap();
        assert!(Provisioner::new(&link).is_err());
    }
}
