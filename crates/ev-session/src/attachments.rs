//! Session-owned Git acquisition shared by transport and native tools.
use crate::{AppendClass, ErrorCode, Inner, Manager, Result, Session, SessionError, lock, text};
use ev_protocol::{
    AttachRequest, AttachmentBinding, AttachmentChange as Change, AttachmentOperation,
    AttachmentPhase as Phase, OwnedWorkspace,
};
use ev_store::{
    git_sources::Catalog,
    git_volumes::{Allocation, Phase as StoragePhase, Store},
};
use serde::Serialize;
use sha2::{Digest as _, Sha256};
use std::{
    fs,
    os::unix::fs::{DirBuilderExt as _, MetadataExt as _, OpenOptionsExt as _, symlink},
    path::{Path, PathBuf},
    sync::atomic::{AtomicUsize, Ordering},
};

static ACTIVE: AtomicUsize = AtomicUsize::new(0);
struct Permit;
impl Permit {
    fn acquire() -> Result<Self> {
        ACTIVE
            .try_update(Ordering::AcqRel, Ordering::Acquire, |n| {
                (n < ev_protocol::MAX_PROVISIONING).then_some(n + 1)
            })
            .map_err(|_| {
                SessionError::unavailable("four attachment workers are active; retry explicitly")
            })?;
        Ok(Self)
    }
}
impl Drop for Permit {
    fn drop(&mut self) {
        ACTIVE.fetch_sub(1, Ordering::AcqRel);
    }
}

struct Worker {
    session: std::sync::Arc<Session>,
    permit: Option<Permit>,
}
impl Drop for Worker {
    fn drop(&mut self) {
        let _owner = lock(&self.session.inner);
        drop(self.permit.take());
        self.session
            .attachment_running
            .store(false, Ordering::Release);
        self.session.changed.notify_all();
    }
}

pub(crate) struct Backend {
    pub(crate) sources: Catalog,
    store: Store,
    gates: PathBuf,
    #[cfg(test)]
    fail_event: std::sync::Mutex<Option<&'static str>>,
}
impl Backend {
    pub(crate) fn open(root: &Path) -> Result<Self> {
        private_directory(root)?;
        let sources = Catalog::open(root.join("sources")).map_err(store_error)?;
        let store = Store::open(root.join("volumes")).map_err(store_error)?;
        let gates = root.join("bindings");
        private_directory(&gates)?;
        Ok(Self {
            sources,
            store,
            gates: fs::canonicalize(gates)?,
            #[cfg(test)]
            fail_event: std::sync::Mutex::new(None),
        })
    }
    fn gate(&self, owner: &str, operation: &str) -> PathBuf {
        let hash =
            Sha256::digest(serde_json::to_vec(&(owner, operation)).expect("strings serialize"));
        self.gates.join(format!("{hash:x}"))
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct AttachmentInspection {
    pub workspace: OwnedWorkspace,
    pub retained: bool,
    pub operation: Option<AttachmentOperation>,
    pub allocation: Option<Allocation>,
}

/// Admission is durable even if scheduling is currently unavailable. Callers
/// retain this operation identity and explicitly start it instead of replacing it.
pub use ev_protocol::AttachmentSubmission;

impl Manager {
    pub(crate) fn ready_attachment_contains(
        &self,
        workspace: &OwnedWorkspace,
        cwd: &Path,
    ) -> Result<bool> {
        let inspection = self.attachment_inspect(&workspace.owner)?;
        if inspection.workspace != *workspace {
            return Err(SessionError::invalid("attachment workspace owner changed"));
        }
        let Some(op) = inspection.operation.filter(|op| op.phase == Phase::Ready) else {
            return Ok(false);
        };
        verify_reservation(workspace, &op)?;
        let backend = self
            .config
            .attachments
            .as_deref()
            .ok_or_else(|| SessionError::unavailable("attachment backend unavailable"))?;
        let target = backend
            .store
            .verify_ready(&workspace.owner, &op.request.operation)
            .map_err(store_error)?;
        let binding = op.binding.as_ref().expect("verified reservation");
        if binding.target.as_deref() != Some(target.to_string_lossy().as_ref())
            || fs::read_link(&binding.gate)? != target
        {
            return Err(SessionError::conflict("attachment binding changed"));
        }
        Ok(cwd.starts_with(fs::canonicalize(target)?))
    }

    /// Configuration authority is checked by the transport, not attachment policy.
    pub fn git_sources(&self) -> Result<&Catalog> {
        self.config
            .attachments
            .as_deref()
            .map(|backend| &backend.sources)
            .ok_or_else(|| SessionError::unavailable("attachment backend unavailable"))
    }

    /// Snapshot-only owner lookup. Unlike `get`, archived inspection does not
    /// acquire a journal writer or run unrelated session recovery.
    pub fn attachment_inspect(&self, id: &str) -> Result<AttachmentInspection> {
        crate::validate_id(id)?;
        let loaded = lock(&self.sessions).get(id).cloned();
        if let Some(session) = loaded {
            return session.attachment_inspect();
        }
        let events = crate::Journal::snapshot(&self.path(id))?;
        let mut state = crate::AuthoritativeState::default();
        for event in events {
            state
                .apply(&event)
                .map_err(|e| SessionError::invalid(e.to_string()))?;
        }
        let workspace: OwnedWorkspace =
            serde_json::from_value(state.session["owned_workspace"].clone())?;
        if workspace.owner != id {
            return self.attachment_inspect(&workspace.owner);
        }
        let backend = self
            .config
            .attachments
            .as_deref()
            .ok_or_else(|| SessionError::unavailable("attachment backend unavailable"))?;
        let allocation = if let Some(op) = &state.attachment {
            match backend.store.inspect(id, &op.request.operation) {
                Ok(a) => Some(a),
                Err(ev_store::Error::Io(e)) if e.kind() == std::io::ErrorKind::NotFound => None,
                Err(e) => return Err(store_error(e)),
            }
        } else {
            None
        };
        Ok(AttachmentInspection {
            workspace,
            retained: state.closed,
            operation: state.attachment,
            allocation,
        })
    }
}

impl Session {
    fn attachment_backend(&self) -> Result<&Backend> {
        self.config
            .attachments
            .as_deref()
            .ok_or_else(|| SessionError::unavailable("attachment backend unavailable"))
    }
    fn attachment_owner(owner: &Inner) -> Result<OwnedWorkspace> {
        let workspace: OwnedWorkspace =
            serde_json::from_value(owner.state.session["owned_workspace"].clone())
                .map_err(|_| SessionError::invalid("an owned blank workspace is required"))?;
        if workspace.owner != text(&owner.state.session, "id") {
            return Err(SessionError::new(
                ErrorCode::Forbidden,
                format!("attachment mutation is owner-only; use {}", workspace.owner),
            ));
        }
        Ok(workspace)
    }
    fn attachment_event(&self, owner: &mut Inner, change: Change) -> Result<()> {
        #[cfg(test)]
        {
            let phase = match &change {
                Change::Accept { .. } => "accept",
                Change::ReserveDestination { .. } => "reserve",
                Change::Bind { .. } => "bind",
                Change::Ready { .. } => "ready",
                _ => "other",
            };
            let mut fail = lock(&self.attachment_backend()?.fail_event);
            if *fail == Some(phase) {
                *fail = None;
                owner.journal.fail_next_sync();
            }
        }
        let class = if matches!(
            &change,
            Change::Accept { .. }
                | Change::ReserveDestination { .. }
                | Change::Start { .. }
                | Change::Retry { .. }
        ) {
            AppendClass::Normal
        } else {
            AppendClass::Finalization
        };
        self.append(
            owner,
            "attachment",
            "attachment",
            serde_json::to_value(change)?,
            class,
        )
    }
    /// Effect-free inspection, including retained allocations. Inherited sessions
    /// project their authoritative owner's operation, never a copied allocation.
    pub fn attachment_inspect(&self) -> Result<AttachmentInspection> {
        let owner = lock(&self.inner);
        let workspace: OwnedWorkspace =
            serde_json::from_value(owner.state.session["owned_workspace"].clone())?;
        if workspace.owner != text(&owner.state.session, "id") {
            drop(owner);
            return self.manager()?.attachment_inspect(&workspace.owner);
        }
        let operation = owner.state.attachment.clone();
        let retained = owner.state.closed;
        drop(owner);
        let allocation = operation
            .as_ref()
            .map(|op| {
                self.attachment_backend()?
                    .store
                    .inspect(&workspace.owner, &op.request.operation)
                    .map_err(store_error)
            })
            .transpose();
        let allocation = match allocation {
            Ok(a) => a,
            Err(e) if e.code == ErrorCode::NotFound => None,
            Err(e) => return Err(e),
        };
        Ok(AttachmentInspection {
            workspace,
            retained,
            operation,
            allocation,
        })
    }
    /// Direct caller admission uses the existing controller boundary. Tool callers
    /// must use `attachment_admit_tool`, which approves the concrete payload.
    pub fn attachment_admit(
        &self,
        client: &str,
        request: AttachRequest,
    ) -> Result<AttachmentOperation> {
        let _work = lock(&self.attachment_work);
        let mut owner = lock(&self.inner);
        self.action(&owner, client)?;
        self.admit_attachment(&mut owner, request)
    }
    /// Approval is bound to this request, not a boolean supplied by an extension.
    pub fn attachment_admit_tool(
        &self,
        call: &ev_protocol::model::ToolCall,
        mut request: AttachRequest,
        cancel: &std::sync::atomic::AtomicBool,
    ) -> Result<AttachmentOperation> {
        {
            let owner = lock(&self.inner);
            let workspace = Self::attachment_owner(&owner)?;
            if owner.state.turn.is_none()
                || call.name != "volume_attach"
                || !owner.state.open_calls().contains(call)
            {
                return Err(SessionError::new(
                    ErrorCode::Forbidden,
                    "attachment requires an active admitted tool invocation",
                ));
            }
            let invocation = serde_json::to_vec(&(&workspace.owner, &owner.state.turn, &call.id))?;
            request.operation = format!("{:x}", Sha256::digest(invocation));
            request.server = self
                .config
                .machine
                .as_ref()
                .map_or_else(|| "local".into(), |machine| machine());
            if owner.state.closed || owner.closing || owner.stopping {
                return Err(SessionError::closed());
            }
        }
        request.validate().map_err(SessionError::invalid)?;
        let effect = format!(
            "attach isolated writable Git source {} revision {} ({}) on {} branch {} at {}",
            request.source.id,
            request.source.revision,
            request.source.endpoint,
            request.server,
            request.branch,
            request.destination
        );
        let full_access =
            text(&lock(&self.inner).state.session["settings"], "permissions") == "full-access";
        if !full_access && !self.approve(call, &effect, cancel)? {
            return Err(SessionError::new(ErrorCode::Forbidden, "attachment denied"));
        }
        if cancel.load(Ordering::Acquire) {
            return Err(SessionError::closed());
        }
        let _work = lock(&self.attachment_work);
        let mut owner = lock(&self.inner);
        if owner.state.closed || owner.closing || owner.stopping {
            return Err(SessionError::closed());
        }
        if owner.state.turn.is_none() || !owner.state.open_calls().contains(call) {
            return Err(SessionError::new(
                ErrorCode::Forbidden,
                "attachment invocation ended before admission",
            ));
        }
        self.admit_attachment(&mut owner, request)
    }
    fn admit_attachment(
        &self,
        owner: &mut Inner,
        request: AttachRequest,
    ) -> Result<AttachmentOperation> {
        let workspace = Self::attachment_owner(owner)?;
        request.validate().map_err(SessionError::invalid)?;
        if request.operation.len() > 128
            || request.destination.len() > 4096
            || !ev_store::project::valid_branch(&request.branch)
        {
            return Err(SessionError::invalid(
                "attachment identity, branch, or destination is invalid or oversized",
            ));
        }
        let server = self
            .config
            .machine
            .as_ref()
            .map_or_else(|| "local".into(), |machine| machine());
        if server != request.server {
            return Err(SessionError::invalid(
                "request executing server differs from this owner",
            ));
        }
        let backend = self.attachment_backend()?;
        if let Some(current) = &owner.state.attachment {
            return ev_protocol::attachment_transition(
                Some(current),
                &Change::Accept { request },
                true,
            )
            .map_err(SessionError::conflict);
        }
        backend
            .sources
            .check_admission(&request)
            .map_err(store_error)?;
        let parent = destination_parent(&workspace, &request.destination)?;
        let leaf = request
            .destination
            .rsplit('/')
            .next()
            .expect("validated path")
            .to_owned();
        if rustix::fs::statat(
            &parent,
            leaf.as_str(),
            rustix::fs::AtFlags::SYMLINK_NOFOLLOW,
        )
        .is_ok()
        {
            return Err(SessionError::conflict("attachment destination exists"));
        }
        let operation = request.operation.clone();
        let gate = backend.gate(&workspace.owner, &operation);
        // acceptance is durable before the exclusive reservation. An interruption
        // before reservation evidence is published fences retry rather than adopts
        // an arbitrary directory entry, even if its text resembles our gate.
        self.attachment_event(owner, Change::Accept { request })?;
        rustix::fs::symlinkat(&gate, &parent, leaf.as_str()).map_err(std::io::Error::from)?;
        let metadata = rustix::fs::statat(
            &parent,
            leaf.as_str(),
            rustix::fs::AtFlags::SYMLINK_NOFOLLOW,
        )
        .map_err(std::io::Error::from)?;
        parent.sync_all()?;
        self.attachment_event(
            owner,
            Change::ReserveDestination {
                operation,
                binding: AttachmentBinding {
                    gate: gate.to_string_lossy().into_owned(),
                    device: device(&metadata),
                    inode: metadata.st_ino,
                    target: None,
                },
            },
        )?;
        Ok(owner.state.attachment.clone().expect("accepted"))
    }
    /// Admit and start an owner-held worker. Disconnect and tool observation
    /// timeout do not cancel this worker; explicit cancel/close join its work.
    pub fn attachment_attach(
        self: &std::sync::Arc<Self>,
        client: &str,
        request: AttachRequest,
    ) -> Result<AttachmentSubmission> {
        let op = self.attachment_admit(client, request)?;
        let scheduling_error = self.start_attachment_worker().err().map(|_| "attachment accepted; inspect and explicitly start this operation when capacity is available".into());
        Ok(AttachmentSubmission {
            operation: op,
            scheduling_error,
        })
    }
    pub fn attachment_attach_tool(
        self: &std::sync::Arc<Self>,
        call: &ev_protocol::model::ToolCall,
        request: AttachRequest,
        cancel: &std::sync::atomic::AtomicBool,
    ) -> Result<AttachmentSubmission> {
        let op = self.attachment_admit_tool(call, request, cancel)?;
        let scheduling_error = self.start_attachment_worker().err().map(|_| "attachment accepted; inspect and explicitly start this operation when capacity is available".into());
        Ok(AttachmentSubmission {
            operation: op,
            scheduling_error,
        })
    }
    /// Explicitly resume pending work; failed work first needs `attachment_retry`.
    pub fn attachment_start(self: &std::sync::Arc<Self>, client: &str) -> Result<()> {
        let owner = lock(&self.inner);
        self.action(&owner, client)?;
        Self::attachment_owner(&owner)?;
        drop(owner);
        self.start_attachment_worker()
    }
    fn start_attachment_worker(self: &std::sync::Arc<Self>) -> Result<()> {
        let owner = lock(&self.inner);
        if owner.state.closed || owner.closing || owner.stopping {
            return Err(SessionError::closed());
        }
        Self::attachment_owner(&owner)?;
        if !owner
            .state
            .attachment
            .as_ref()
            .is_some_and(|op| matches!(op.phase, Phase::Accepted | Phase::Provisioning))
        {
            return Ok(());
        }
        if self.attachment_running.load(Ordering::Acquire) {
            return Ok(());
        }
        let permit = Permit::acquire()?;
        self.attachment_running.store(true, Ordering::Release);
        drop(owner);
        let session = self.clone();
        if let Err(error) = std::thread::Builder::new()
            .name("ev-attachment".into())
            .spawn(move || {
                let _worker = Worker {
                    session: session.clone(),
                    permit: Some(permit),
                };
                while let Ok(op) = session.advance_attachment(None) {
                    if !matches!(op.phase, Phase::Accepted | Phase::Provisioning) {
                        break;
                    }
                }
            })
        {
            let _owner = lock(&self.inner);
            self.attachment_running.store(false, Ordering::Release);
            self.changed.notify_all();
            return Err(error.into());
        }
        Ok(())
    }

    /// Explicitly execute one storage stage. No worker is spawned, no queue grows,
    /// and no network or Git effect runs under the session-state mutex.
    pub fn attachment_advance(&self, client: &str) -> Result<AttachmentOperation> {
        let _permit = Permit::acquire()?;
        self.advance_attachment(Some(client))
    }
    fn advance_attachment(&self, client: Option<&str>) -> Result<AttachmentOperation> {
        let _work = if client.is_none() {
            lock(&self.attachment_work)
        } else {
            self.attachment_work
                .try_lock()
                .map_err(|_| SessionError::conflict("attachment worker is active"))?
        };
        let (workspace, operation) = {
            let mut owner = lock(&self.inner);
            if let Some(client) = client {
                self.action(&owner, client)?;
            } else if owner.state.closed || owner.closing || owner.stopping {
                return Err(SessionError::closed());
            }
            let workspace = Self::attachment_owner(&owner)?;
            let op = owner
                .state
                .attachment
                .clone()
                .ok_or_else(SessionError::not_found)?;
            if matches!(
                op.phase,
                Phase::Ready | Phase::Canceled | Phase::Failed | Phase::CancelRequested
            ) {
                return Ok(op);
            }
            verify_reservation(&workspace, &op)?;
            if op.phase == Phase::Accepted {
                self.attachment_event(
                    &mut owner,
                    Change::Start {
                        operation: op.request.operation.clone(),
                    },
                )?;
            }
            (workspace, op.request.operation)
        };
        let backend = self.attachment_backend()?;
        let request = lock(&self.inner)
            .state
            .attachment
            .as_ref()
            .expect("accepted")
            .request
            .clone();
        let result = run(async {
            backend
                .store
                .reserve_admitted(&backend.sources, &workspace.owner, request)
                .await?;
            backend
                .store
                .advance(
                    &backend.sources,
                    &workspace.owner,
                    &operation,
                    &self.attachment_cancel,
                )
                .await
        });
        let mut owner = lock(&self.inner);
        if owner
            .state
            .attachment
            .as_ref()
            .is_some_and(|op| op.phase == Phase::CancelRequested)
        {
            return Ok(owner.state.attachment.clone().expect("accepted"));
        }
        match result {
            Ok(allocation) => {
                if let Some(commit) = allocation.commit.clone() {
                    self.attachment_event(&mut owner, Change::Pin { operation: operation.clone(), commit })?;
                }
                if allocation.phase == StoragePhase::Ready {
                    let target = backend.store.verify_ready(&workspace.owner, &operation).map_err(store_error)?;
                    let op = owner.state.attachment.clone().expect("accepted");
                    verify_reservation(&workspace, &op)?;
                    self.attachment_event(&mut owner, Change::Bind { operation: operation.clone(), target: target.to_string_lossy().into_owned() })?;
                    let gate = &op.binding.as_ref().expect("verified reservation").gate;
                    match symlink(&target, gate) {
                        Ok(()) => (),
                        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists && fs::read_link(gate)? == target => (),
                        Err(e) => return Err(e.into()),
                    }
                    sync_directory(&backend.gates)?;
                    backend.store.verify_ready(&workspace.owner, &operation).map_err(store_error)?;
                    verify_reservation(&workspace, owner.state.attachment.as_ref().expect("accepted"))?;
                    self.attachment_event(&mut owner, Change::Ready { operation, instance: allocation.instance, commit: allocation.commit.expect("storage ready") })?;
                }
            }
            Err(_) => self.attachment_event(&mut owner, Change::Fail { operation, error: "Git acquisition failed; retained allocation requires explicit inspection/retry".into(), retryable: true, reconciliation_required: false })?,
        }
        Ok(owner.state.attachment.clone().expect("accepted"))
    }
    pub fn attachment_retry(&self, client: &str) -> Result<AttachmentOperation> {
        let _work = lock(&self.attachment_work);
        let mut owner = lock(&self.inner);
        self.action(&owner, client)?;
        let workspace = Self::attachment_owner(&owner)?;
        let op = owner
            .state
            .attachment
            .clone()
            .ok_or_else(SessionError::not_found)?;
        if matches!(op.phase, Phase::Ready | Phase::Canceled) {
            return Ok(op);
        }
        verify_reservation(&workspace, &op)?;
        self.attachment_backend()?
            .sources
            .check_acquisition(&op.request.source.id)
            .map_err(store_error)?;
        self.attachment_event(
            &mut owner,
            Change::Retry {
                operation: op.request.operation,
            },
        )?;
        Ok(owner.state.attachment.clone().expect("accepted"))
    }
    pub fn attachment_cancel(&self, client: &str) -> Result<AttachmentOperation> {
        {
            let owner = lock(&self.inner);
            self.action(&owner, client)?;
            Self::attachment_owner(&owner)?;
        }
        self.cancel_attachment_work()?;
        lock(&self.inner)
            .state
            .attachment
            .clone()
            .ok_or_else(SessionError::not_found)
    }
    pub(crate) fn cancel_attachment_work(&self) -> Result<()> {
        let operation = {
            let mut owner = lock(&self.inner);
            let Some(op) = owner.state.attachment.clone() else {
                return Ok(());
            };
            if matches!(op.phase, Phase::Ready | Phase::Canceled) {
                while self.attachment_running.load(Ordering::Acquire) {
                    owner = self
                        .changed
                        .wait(owner)
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                }
                return Ok(());
            }
            Self::attachment_owner(&owner)?;
            self.attachment_event(
                &mut owner,
                Change::Cancel {
                    operation: op.request.operation.clone(),
                },
            )?;
            self.attachment_cancel.cancel();
            op.request.operation
        };
        let work = lock(&self.attachment_work);
        let id = text(&lock(&self.inner).state.session, "id").to_owned();
        let backend = self.attachment_backend()?;
        match backend.store.inspect(&id, &operation) {
            Ok(_) => {
                run(backend.store.cancel(&id, &operation)).map_err(store_error)?;
            }
            Err(ev_store::Error::Io(e)) if e.kind() == std::io::ErrorKind::NotFound => (),
            Err(e) => return Err(store_error(e)),
        }
        let mut owner = lock(&self.inner);
        self.attachment_event(&mut owner, Change::Canceled { operation })?;
        drop(work);
        while self.attachment_running.load(Ordering::Acquire) {
            owner = self
                .changed
                .wait(owner)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }
        Ok(())
    }
}

fn run<T>(future: impl std::future::Future<Output = T>) -> T {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("attachment runtime")
        .block_on(future)
}
fn store_error(error: ev_store::Error) -> SessionError {
    match error {
        ev_store::Error::Io(e) if e.kind() == std::io::ErrorKind::NotFound => {
            SessionError::not_found()
        }
        ev_store::Error::Conflict(_) => SessionError::conflict(
            "attachment source or operation conflicts; refresh the approved request",
        ),
        _ => {
            SessionError::unavailable("attachment storage unavailable; inspect retained ownership")
        }
    }
}
fn sync_directory(path: &Path) -> Result<()> {
    fs::File::open(path)?.sync_all()?;
    Ok(())
}
fn destination_parent(workspace: &OwnedWorkspace, destination: &str) -> Result<fs::File> {
    use rustix::fs::{Mode, OFlags, openat};
    let directory = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_DIRECTORY)
        .open(&workspace.root)?;
    let m = directory.metadata()?;
    if m.dev() != workspace.device || m.ino() != workspace.inode {
        return Err(SessionError::conflict("workspace root identity changed"));
    }
    let mut directory = directory;
    let parts: Vec<_> = destination.split('/').collect();
    for part in &parts[..parts.len() - 1] {
        directory = openat(
            &directory,
            *part,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .map_err(std::io::Error::from)?
        .into();
    }
    Ok(directory)
}
fn verify_reservation(workspace: &OwnedWorkspace, op: &AttachmentOperation) -> Result<()> {
    let binding = op.binding.as_ref().ok_or_else(|| {
        SessionError::conflict("destination reservation is uncertain; retained intent is fenced")
    })?;
    let parent = destination_parent(workspace, &op.request.destination)?;
    let leaf = op
        .request
        .destination
        .rsplit('/')
        .next()
        .expect("validated path");
    let metadata = rustix::fs::statat(&parent, leaf, rustix::fs::AtFlags::SYMLINK_NOFOLLOW)
        .map_err(std::io::Error::from)?;
    let target = rustix::fs::readlinkat(&parent, leaf, Vec::new()).map_err(std::io::Error::from)?;
    if metadata.st_mode & libc::S_IFMT != libc::S_IFLNK
        || device(&metadata) != binding.device
        || metadata.st_ino != binding.inode
        || target.to_bytes() != binding.gate.as_bytes()
    {
        return Err(SessionError::conflict(
            "destination reservation replaced; attachment fenced",
        ));
    }
    Ok(())
}

#[allow(clippy::cast_sign_loss, clippy::unnecessary_cast)]
fn device(stat: &rustix::fs::Stat) -> u64 {
    stat.st_dev as u64
}

#[cfg(test)]
mod tests;

fn private_directory(path: &Path) -> Result<()> {
    match fs::DirBuilder::new().mode(0o700).create(path) {
        Ok(()) => (),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => (),
        Err(e) => return Err(e.into()),
    }
    let m = fs::symlink_metadata(path)?;
    if !m.is_dir() || m.mode() & 0o077 != 0 || m.uid() != rustix::process::getuid().as_raw() {
        return Err(SessionError::invalid(
            "attachment state requires an owned private real directory",
        ));
    }
    sync_directory(path)?;
    if let Some(parent) = path.parent() {
        sync_directory(parent)?;
    }
    Ok(())
}
