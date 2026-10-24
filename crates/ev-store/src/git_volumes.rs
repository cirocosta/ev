//! Retained Git allocations. Storage readiness is not session attachment readiness.
use crate::{
    Error, Result, fs,
    git_sources::Catalog,
    hex, invalid,
    project::{Definition, Provisioner},
};
use ev_protocol::AttachRequest;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs::File,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
};
use tokio_util::sync::CancellationToken;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    Reserved,
    Pinned,
    Materializing,
    Built,
    Ready,
    Canceled,
}

/// Every attempt path is owned before its first filesystem effect. Failed and
/// interrupted attempts remain in this record; no cleanup/reset API is provided.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Allocation {
    pub owner: String,
    pub request: AttachRequest,
    pub instance: String,
    pub phase: Phase,
    pub commit: Option<String>,
    pub attempts: Vec<PathBuf>,
    pub ready_identity: Option<(u64, u64)>,
}

#[derive(Debug, Clone)]
pub struct Store {
    root: PathBuf,
    #[cfg(test)]
    fail_before_save: std::sync::Arc<std::sync::Mutex<Option<Phase>>>,
}
impl Store {
    pub fn open(root: impl Into<PathBuf>) -> Result<Self> {
        let root = root.into();
        if !root.is_absolute() {
            return Err(invalid("volume store requires absolute root"));
        }
        fs::private_dir(&root)?;
        let root = std::fs::canonicalize(root)?;
        fs::sync(&root)?;
        fs::sync(
            root.parent()
                .ok_or_else(|| invalid("volume root requires parent"))?,
        )?;
        Ok(Self {
            root,
            #[cfg(test)]
            fail_before_save: std::sync::Arc::default(),
        })
    }
    fn key(owner: &str, operation: &str) -> String {
        hex(&Sha256::digest(
            serde_json::to_vec(&(owner, operation)).expect("strings serialize"),
        ))
    }
    fn journal(&self, key: &str) -> PathBuf {
        self.root.join(format!("{key}.json"))
    }
    fn read(&self, key: &str) -> Result<Allocation> {
        let a: Allocation =
            serde_json::from_value(fs::unique_json(&fs::read(&self.journal(key), 1 << 20)?)?)?;
        a.request.validate().map_err(Error::Invalid)?;
        if a.instance != key
            || Self::key(&a.owner, &a.request.operation) != key
            || a.attempts.len() > 32
            || a.attempts
                .iter()
                .enumerate()
                .any(|(i, p)| *p != self.root.join(key).join(format!("attempt-{i}")))
            || a.commit.as_ref().is_some_and(|c| !crate::valid_hex(c, 40))
            || (!matches!(a.phase, Phase::Reserved | Phase::Canceled) && a.commit.is_none())
            || (matches!(a.phase, Phase::Materializing | Phase::Built | Phase::Ready)
                && a.attempts.is_empty())
            || (matches!(a.phase, Phase::Built | Phase::Ready) && a.ready_identity.is_none())
        {
            return Err(invalid("invalid volume ownership journal"));
        }
        Ok(a)
    }
    fn save(&self, a: &Allocation) -> Result<()> {
        #[cfg(test)]
        {
            let mut fail = self.fail_before_save.lock().unwrap();
            if fail.as_ref() == Some(&a.phase) {
                *fail = None;
                return Err(std::io::Error::other("injected journal publication failure").into());
            }
        }
        fs::replace(&self.journal(&a.instance), &serde_json::to_vec(a)?)
    }
    async fn lock(&self, key: &str) -> Result<File> {
        let file = fs::open_file(
            &self.root.join(format!("{key}.lock")),
            fs::OpenMode::ReadWriteCreate,
        )?;
        loop {
            match file.try_lock() {
                Ok(()) => return Ok(file),
                Err(std::fs::TryLockError::WouldBlock) => {
                    tokio::time::sleep(std::time::Duration::from_millis(10)).await;
                }
                Err(std::fs::TryLockError::Error(e)) => return Err(e.into()),
            }
        }
    }
    /// Call only after session admission/approval. This reserves storage, not a
    /// destination in the workspace. Existing identities bypass fresh admission.
    pub async fn reserve(
        &self,
        catalog: &Catalog,
        owner: &str,
        request: AttachRequest,
    ) -> Result<Allocation> {
        self.reserve_inner(catalog, owner, request, false).await
    }
    /// Reserve from a session's already durable, approved snapshot. Catalog edits
    /// cannot redirect that intent; removal still blocks new acquisition.
    pub async fn reserve_admitted(
        &self,
        catalog: &Catalog,
        owner: &str,
        request: AttachRequest,
    ) -> Result<Allocation> {
        self.reserve_inner(catalog, owner, request, true).await
    }
    async fn reserve_inner(
        &self,
        catalog: &Catalog,
        owner: &str,
        request: AttachRequest,
        admitted: bool,
    ) -> Result<Allocation> {
        request.validate().map_err(Error::Invalid)?;
        if owner.is_empty() || owner.len() > 128 || request.operation.len() > 128 {
            return Err(invalid("invalid volume identity"));
        }
        let key = Self::key(owner, &request.operation);
        let _lock = self.lock(&key).await?;
        match self.read(&key) {
            Ok(a) => {
                return if a.owner == owner && a.request == request {
                    Ok(a)
                } else {
                    Err(Error::Conflict("operation payload changed".into()))
                };
            }
            Err(Error::Io(e)) if e.kind() == std::io::ErrorKind::NotFound => (),
            Err(e) => return Err(e),
        }
        if admitted {
            catalog.check_acquisition(&request.source.id)?;
        } else {
            catalog.check_admission(&request)?;
        }
        let a = Allocation {
            owner: owner.into(),
            request,
            instance: key,
            phase: Phase::Reserved,
            commit: None,
            attempts: vec![],
            ready_identity: None,
        };
        self.save(&a)?;
        Ok(a)
    }
    /// Pure observation: never starts Git or creates allocation directories.
    pub fn inspect(&self, owner: &str, operation: &str) -> Result<Allocation> {
        self.read(&Self::key(owner, operation))
    }
    /// Verify the recorded storage directory before a later session binding.
    /// This does not claim the workspace-relative destination is reserved/bound.
    pub fn verify_ready(&self, owner: &str, operation: &str) -> Result<PathBuf> {
        let a = self.inspect(owner, operation)?;
        if a.phase != Phase::Ready {
            return Err(invalid("volume is not storage-ready"));
        }
        Self::verify_directory(&a)
    }
    fn verify_directory(a: &Allocation) -> Result<PathBuf> {
        let path = a
            .attempts
            .last()
            .ok_or_else(|| invalid("missing attempt"))?;
        let m = std::fs::symlink_metadata(path)?;
        if !m.is_dir() || Some((m.dev(), m.ino())) != a.ready_identity {
            return Err(invalid("allocation directory replaced"));
        }
        Ok(path.clone())
    }
    pub async fn cancel(&self, owner: &str, operation: &str) -> Result<Allocation> {
        let key = Self::key(owner, operation);
        let _lock = self.lock(&key).await?;
        let mut a = self.read(&key)?;
        if a.phase != Phase::Ready {
            a.phase = Phase::Canceled;
            self.save(&a)?;
        }
        Ok(a)
    }
    /// Perform one bounded stage. Explicit caller scheduling/retry is required;
    /// archived inspection must not call this. Errors retain the last durable
    /// stage. A materializing retry creates a new owned attempt, never resets one.
    pub async fn advance(
        &self,
        catalog: &Catalog,
        owner: &str,
        operation: &str,
        cancellation: &CancellationToken,
    ) -> Result<Allocation> {
        self.advance_inner(catalog, owner, operation, cancellation, None)
            .await
    }
    async fn advance_inner(
        &self,
        catalog: &Catalog,
        owner: &str,
        operation: &str,
        cancellation: &CancellationToken,
        fixture: Option<&Path>,
    ) -> Result<Allocation> {
        let key = Self::key(owner, operation);
        let _lock = self.lock(&key).await?;
        let mut a = self.read(&key)?;
        if matches!(a.phase, Phase::Ready | Phase::Canceled) {
            return Ok(a);
        }
        if cancellation.is_cancelled() {
            return Err(Error::Cancelled);
        }
        catalog.check_acquisition(&a.request.source.id)?;
        let area = self.root.join(&key);
        // ownership was synced by reserve before this directory or Git cache exists.
        fs::private_dir(&area)?;
        fs::sync(&self.root)?;
        let provisioner = Provisioner::new(area.join("acquisition"))?;
        let definition = Definition {
            repository: fixture.map_or_else(
                || a.request.source.endpoint.clone(),
                |p| p.to_string_lossy().into_owned(),
            ),
            base_branch: a.request.branch.clone(),
        };
        let intent =
            provisioner.intent(&key[..32], &a.request.source.alias, &definition, &key, None)?;
        match a.phase {
            Phase::Reserved => {
                // retain selection independently of phase publication: a failed pin
                // save must never allow a subsequent fetch to advance this operation.
                let selection = area.join("selection.json");
                let commit = match fs::read(&selection, 1024) {
                    Ok(bytes) => {
                        let commit: String = serde_json::from_value(fs::unique_json(&bytes)?)?;
                        if !crate::valid_hex(&commit, 40) {
                            return Err(invalid("invalid retained commit selection"));
                        }
                        commit
                    }
                    Err(Error::Io(e)) if e.kind() == std::io::ErrorKind::NotFound => {
                        let commit = provisioner.select(&intent, cancellation).await?;
                        fs::replace(&selection, &serde_json::to_vec(&commit)?)?;
                        commit
                    }
                    Err(e) => return Err(e),
                };
                provisioner.sync_selection(&intent)?;
                a.commit = Some(commit);
                a.phase = Phase::Pinned;
                self.save(&a)?;
            }
            Phase::Pinned | Phase::Materializing => {
                if a.attempts.len() >= 32 {
                    return Err(invalid(
                        "retained attempt limit reached; inspect allocation",
                    ));
                }
                let path = area.join(format!("attempt-{}", a.attempts.len()));
                a.attempts.push(path.clone());
                a.phase = Phase::Materializing;
                self.save(&a)?;
                catalog.check_acquisition(&a.request.source.id)?;
                provisioner
                    .retained_checkout(
                        &intent,
                        a.commit
                            .as_deref()
                            .ok_or_else(|| invalid("missing pinned commit"))?,
                        &path,
                        cancellation,
                    )
                    .await?;
                fs::sync(&area)?;
                let m = std::fs::symlink_metadata(&path)?;
                a.ready_identity = Some((m.dev(), m.ino()));
                a.phase = Phase::Built;
                self.save(&a)?;
            }
            Phase::Built => {
                Self::verify_directory(&a)?;
                a.phase = Phase::Ready;
                self.save(&a)?;
            }
            Phase::Ready | Phase::Canceled => unreachable!(),
        }
        Ok(a)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ev_protocol::{GitSource, SourceMutation};
    use std::{os::unix::fs::PermissionsExt, process::Command};
    struct Fixture {
        _temp: tempfile::TempDir,
        store: Store,
        catalog: Catalog,
        repo: PathBuf,
    }
    fn git(repo: &Path, args: &[&str]) -> String {
        let out = Command::new("git")
            .arg("-C")
            .arg(repo)
            .args(args)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_AUTHOR_NAME", "test")
            .env("GIT_AUTHOR_EMAIL", "test@example.invalid")
            .env("GIT_COMMITTER_NAME", "test")
            .env("GIT_COMMITTER_EMAIL", "test@example.invalid")
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap().trim().into()
    }
    impl Fixture {
        fn new() -> Self {
            let temp = tempfile::tempdir().unwrap();
            std::fs::set_permissions(temp.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
            let repo = temp.path().join("source");
            std::fs::create_dir(&repo).unwrap();
            git(&repo, &["init", "-b", "main"]);
            std::fs::write(repo.join("file"), "one").unwrap();
            git(&repo, &["add", "file"]);
            git(&repo, &["commit", "-m", "one"]);
            let store = Store::open(temp.path().join("volumes")).unwrap();
            let catalog = Catalog::open(temp.path().join("catalog")).unwrap();
            catalog
                .mutate(
                    SourceMutation::Create {
                        source: Self::request("op").source,
                    },
                    true,
                )
                .unwrap();
            Self {
                _temp: temp,
                store,
                catalog,
                repo,
            }
        }
        fn request(op: &str) -> AttachRequest {
            AttachRequest {
                operation: op.into(),
                source: GitSource {
                    id: "source".into(),
                    revision: 1,
                    alias: "api".into(),
                    endpoint: "https://example.invalid/api.git".into(),
                    default_branch: "main".into(),
                },
                server: "server".into(),
                branch: "main".into(),
                destination: "api".into(),
            }
        }
        async fn reserve(&self, op: &str) -> Allocation {
            self.store
                .reserve(&self.catalog, "owner", Self::request(op))
                .await
                .unwrap()
        }
        async fn step(&self, op: &str) -> Allocation {
            self.store
                .advance_inner(
                    &self.catalog,
                    "owner",
                    op,
                    &CancellationToken::new(),
                    Some(&self.repo),
                )
                .await
                .unwrap()
        }
        fn remove(&self) {
            self.catalog
                .mutate(
                    SourceMutation::Remove {
                        id: "source".into(),
                        expected_revision: 1,
                    },
                    true,
                )
                .unwrap();
        }
    }
    #[tokio::test]
    async fn synced_selection_survives_failed_pin_publication() {
        let f = Fixture::new();
        f.reserve("op").await;
        let original = git(&f.repo, &["rev-parse", "HEAD"]);
        *f.store.fail_before_save.lock().unwrap() = Some(Phase::Pinned);
        assert!(
            f.store
                .advance_inner(
                    &f.catalog,
                    "owner",
                    "op",
                    &CancellationToken::new(),
                    Some(&f.repo)
                )
                .await
                .is_err()
        );
        assert_eq!(
            f.store.inspect("owner", "op").unwrap().phase,
            Phase::Reserved
        );
        std::fs::write(f.repo.join("file"), "two").unwrap();
        git(&f.repo, &["commit", "-am", "two"]);
        let reopened = Store::open(&f.store.root).unwrap();
        let pin = reopened
            .advance_inner(
                &f.catalog,
                "owner",
                "op",
                &CancellationToken::new(),
                Some(&f.repo),
            )
            .await
            .unwrap();
        assert_eq!(pin.commit.as_deref(), Some(original.as_str()));
    }
    #[tokio::test]
    async fn pinned_resume_ready_edits_and_independent_instances() {
        let f = Fixture::new();
        f.reserve("op").await;
        let pin = f.step("op").await;
        std::fs::write(f.repo.join("file"), "two").unwrap();
        git(&f.repo, &["commit", "-am", "two"]);
        let reopened = Store::open(&f.store.root).unwrap();
        assert_eq!(reopened.inspect("owner", "op").unwrap(), pin);
        let built = f.step("op").await;
        let path = &built.attempts[0];
        assert_eq!(std::fs::read_to_string(path.join("file")).unwrap(), "one");
        let ready = f.step("op").await;
        assert_eq!(ready.phase, Phase::Ready);
        assert_eq!(f.store.verify_ready("owner", "op").unwrap(), *path);
        std::fs::write(path.join("file"), "edited").unwrap();
        git(path, &["add", "file"]);
        let index = std::fs::read(path.join(".git/index")).unwrap();
        assert_eq!(f.reserve("op").await, ready);
        assert_eq!(f.step("op").await, ready);
        assert_eq!(std::fs::read(path.join(".git/index")).unwrap(), index);
        assert_eq!(
            std::fs::read_to_string(path.join("file")).unwrap(),
            "edited"
        );
        f.reserve("other").await;
        f.step("other").await;
        let other = f.step("other").await;
        assert_eq!(
            std::fs::read_to_string(other.attempts[0].join("file")).unwrap(),
            "two"
        );
        assert_ne!(other.commit, pin.commit);
        let mut changed = Fixture::request("op");
        changed.destination = "different".into();
        assert!(f.store.reserve(&f.catalog, "owner", changed).await.is_err());
    }
    #[tokio::test]
    async fn interrupted_allocation_materialization_and_publication_are_owned() {
        let f = Fixture::new();
        let reserved = f.reserve("op").await;
        assert!(!f.store.root.join(&reserved.instance).exists());
        f.step("op").await;
        // simulate interruption after journaled allocation but during Git writes.
        let mut interrupted = f.store.inspect("owner", "op").unwrap();
        let partial = f.store.root.join(&interrupted.instance).join("attempt-0");
        interrupted.phase = Phase::Materializing;
        interrupted.attempts.push(partial.clone());
        f.store.save(&interrupted).unwrap();
        fs::private_dir(&partial).unwrap();
        std::fs::write(partial.join("partial"), "retain").unwrap();
        let built = f.step("op").await;
        assert_eq!(built.attempts.len(), 2);
        assert_eq!(
            std::fs::read_to_string(partial.join("partial")).unwrap(),
            "retain"
        );
        // lost ready response and restart observe the same durable instance.
        let reopened = Store::open(&f.store.root).unwrap();
        assert_eq!(reopened.inspect("owner", "op").unwrap(), built);
        assert_eq!(f.step("op").await.phase, Phase::Ready);
        assert_eq!(f.step("op").await.phase, Phase::Ready);
    }
    #[tokio::test]
    async fn cancellation_and_removal_fence_effects_retain_inspection() {
        for stage in 0..4 {
            let f = Fixture::new();
            f.reserve("op").await;
            for _ in 0..stage {
                f.step("op").await;
            }
            let before = f.store.inspect("owner", "op").unwrap();
            f.remove();
            if stage < 3 {
                assert!(
                    f.store
                        .advance(&f.catalog, "owner", "op", &CancellationToken::new())
                        .await
                        .is_err()
                );
            }
            assert_eq!(f.store.inspect("owner", "op").unwrap(), before);
            let canceled = f.store.cancel("owner", "op").await.unwrap();
            assert_eq!(
                canceled.phase,
                if stage == 3 {
                    Phase::Ready
                } else {
                    Phase::Canceled
                }
            );
            assert_eq!(f.step("op").await, canceled);
            assert!(
                f.store
                    .reserve(&f.catalog, "owner", Fixture::request("new"))
                    .await
                    .is_err()
            );
        }
    }
    #[tokio::test]
    async fn failed_fetch_and_canceled_worker_preserve_reservation() {
        let f = Fixture::new();
        let initial = f.reserve("op").await;
        let token = CancellationToken::new();
        token.cancel();
        assert!(
            f.store
                .advance(&f.catalog, "owner", "op", &token)
                .await
                .is_err()
        );
        let missing = f.repo.join("missing");
        assert!(
            f.store
                .advance_inner(
                    &f.catalog,
                    "owner",
                    "op",
                    &CancellationToken::new(),
                    Some(&missing)
                )
                .await
                .is_err()
        );
        assert_eq!(f.store.inspect("owner", "op").unwrap(), initial);
        // only the private fixture seam changes endpoints; public requests always
        // use the immutable admitted snapshot, even after catalog edits.
        assert_eq!(f.step("op").await.phase, Phase::Pinned);
    }
    #[tokio::test]
    async fn materialization_failure_retains_every_attempt() {
        let f = Fixture::new();
        let commit = git(&f.repo, &["rev-parse", "HEAD"]);
        git(
            &f.repo,
            &[
                "update-index",
                "--add",
                "--cacheinfo",
                &format!("160000,{commit},submodule"),
            ],
        );
        git(&f.repo, &["commit", "-m", "gitlink"]);
        f.reserve("op").await;
        f.step("op").await;
        for count in 1..=2 {
            assert!(
                f.store
                    .advance_inner(
                        &f.catalog,
                        "owner",
                        "op",
                        &CancellationToken::new(),
                        Some(&f.repo)
                    )
                    .await
                    .is_err()
            );
            let partial = f.store.inspect("owner", "op").unwrap();
            assert_eq!(partial.phase, Phase::Materializing);
            assert_eq!(partial.attempts.len(), count);
            assert!(
                partial
                    .attempts
                    .iter()
                    .all(|path| path.join(".git").is_dir())
            );
        }
        assert_eq!(
            f.store.cancel("owner", "op").await.unwrap().phase,
            Phase::Canceled
        );
    }
    #[tokio::test]
    async fn ready_publication_rejects_directory_substitution() {
        let f = Fixture::new();
        f.reserve("op").await;
        f.step("op").await;
        let built = f.step("op").await;
        let path = &built.attempts[0];
        std::fs::rename(path, path.with_extension("retained-test")).unwrap();
        fs::private_dir(path).unwrap();
        assert!(
            f.store
                .advance(&f.catalog, "owner", "op", &CancellationToken::new())
                .await
                .is_err()
        );
        assert_eq!(f.store.inspect("owner", "op").unwrap(), built);
    }
    #[tokio::test]
    async fn accepted_snapshot_survives_catalog_edit_and_handles_serialize() {
        let f = Fixture::new();
        let other = Store::open(&f.store.root).unwrap();
        let (a, b) = tokio::join!(
            f.store.reserve(&f.catalog, "owner", Fixture::request("op")),
            other.reserve(&f.catalog, "owner", Fixture::request("op"))
        );
        assert_eq!(a.unwrap(), b.unwrap());
        let mut changed = Fixture::request("op").source;
        changed.revision = 2;
        changed.endpoint = "https://example.invalid/different.git".into();
        f.catalog
            .mutate(
                SourceMutation::Update {
                    expected_revision: 1,
                    source: changed,
                },
                true,
            )
            .unwrap();
        assert_eq!(f.reserve("op").await.request, Fixture::request("op"));
        assert_eq!(f.step("op").await.phase, Phase::Pinned);
        assert!(
            f.store
                .reserve(&f.catalog, "owner", Fixture::request("new"))
                .await
                .is_err()
        );
    }
    #[tokio::test]
    async fn journal_failures_at_allocation_materialization_and_ready_resume() {
        let f = Fixture::new();
        *f.store.fail_before_save.lock().unwrap() = Some(Phase::Reserved);
        assert!(
            f.store
                .reserve(&f.catalog, "owner", Fixture::request("op"))
                .await
                .is_err()
        );
        assert!(f.store.inspect("owner", "op").is_err());
        f.reserve("op").await;
        f.step("op").await;
        *f.store.fail_before_save.lock().unwrap() = Some(Phase::Materializing);
        assert!(
            f.store
                .advance_inner(
                    &f.catalog,
                    "owner",
                    "op",
                    &CancellationToken::new(),
                    Some(&f.repo)
                )
                .await
                .is_err()
        );
        assert_eq!(
            f.store.inspect("owner", "op").unwrap().attempts,
            Vec::<PathBuf>::new()
        );
        *f.store.fail_before_save.lock().unwrap() = Some(Phase::Built);
        assert!(
            f.store
                .advance_inner(
                    &f.catalog,
                    "owner",
                    "op",
                    &CancellationToken::new(),
                    Some(&f.repo)
                )
                .await
                .is_err()
        );
        let interrupted = f.store.inspect("owner", "op").unwrap();
        assert_eq!(interrupted.phase, Phase::Materializing);
        assert!(interrupted.attempts[0].join("file").is_file());
        let built = f.step("op").await;
        assert_eq!(built.attempts.len(), 2);
        *f.store.fail_before_save.lock().unwrap() = Some(Phase::Ready);
        assert!(
            f.store
                .advance(&f.catalog, "owner", "op", &CancellationToken::new())
                .await
                .is_err()
        );
        assert_eq!(f.store.inspect("owner", "op").unwrap(), built);
        let reopened = Store::open(&f.store.root).unwrap();
        assert_eq!(
            reopened
                .advance(&f.catalog, "owner", "op", &CancellationToken::new())
                .await
                .unwrap()
                .phase,
            Phase::Ready
        );
    }
    #[tokio::test]
    async fn local_public_requests_are_rejected_without_allocation() {
        let f = Fixture::new();
        let mut request = Fixture::request("op");
        request.source.endpoint = f.repo.to_string_lossy().into_owned();
        assert!(f.store.reserve(&f.catalog, "owner", request).await.is_err());
        assert!(f.store.inspect("owner", "op").is_err());
    }
}
