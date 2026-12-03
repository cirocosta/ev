//! Archiving a session and deleting archived ones, off the UI thread.
//!
//! Neither is a [`Command`](crate::Command): a command belongs to an open
//! session's queue, and these act on sessions that are not open, on a
//! whole tree of them. They answer through callbacks that the window ties
//! to the state that asked.
//!
//! Archiving ([`Hub::archive_session`](crate::Hub::archive_session)) is
//! planned from the directory: the session and the subagents under it
//! that are not archived yet, leaves first, sent one after another. The
//! first step that fails stops the rest, so an owner is never archived
//! while a descendant's cleanup is unconfirmed. It starts at once, with
//! no confirmation: that is the old viewer's rule, which the window keeps.
//!
//! Deleting is planned and run apart, so the window can ask first.
//! [`Hub::plan_delete`](crate::Hub::plan_delete) says what a selection
//! would remove, or why a session stays;
//! [`Hub::delete_sessions`](crate::Hub::delete_sessions) checks the plan
//! against the directory again, then deletes leaves first and keeps a
//! parent whose child could not be deleted.
//!
//! An error that can only arise after the server acted (the connection
//! lost after the request left, an answer that is no answer, a proxy's
//! status) is `Uncertain`, never a failure: the session may be archived,
//! or gone, and the caller must say so.

use std::sync::Arc;

use ev_client::Error;
use rustc_hash::{FxHashMap, FxHashSet};

use crate::archives::ArchiveSnap;
use crate::directory::{DirectorySnap, MachineStatus, SessionKey, SessionStatus, Summary};

use crate::request::{RequestError, client_error_text};

/// What one step of an archive asks of a session's server.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ArchiveStep {
    /// Take control of the session first: the user confirmed it.
    pub claim: bool,
    /// Retry a durable volume cleanup for this exact journal.
    pub reclaim_retry: Option<Arc<str>>,
    pub keep_workspace: bool,
    /// Discard the managed workspace with its uncommitted files and
    /// unpushed commits: the user confirmed it for this session.
    pub force: bool,
    /// The step's session is the one the user archived: it keeps the
    /// approved summary, which is the session's own while it has none.
    pub owner: bool,
}

/// Why a step of an archive did not finish.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ArchiveError {
    /// Another client controls the session. Nothing was claimed.
    NotController,
    /// The workspace holds uncommitted files or unpushed commits, so it
    /// was kept; the session is closed.
    WorkspaceDirty(Arc<str>),
    /// The archive may or may not have happened: the connection was
    /// lost, the answer could not be read, or a proxy answered in the
    /// server's place. It was not sent again.
    Uncertain(Arc<str>),
    /// The server refused with this code and these words.
    Refused { code: Arc<str>, message: Arc<str> },
    /// The request failed before it was sent.
    Failed(RequestError),
}

impl std::fmt::Display for ArchiveError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotController => f.write_str(
                "Another client has control. Click the archive button again to take control and archive.",
            ),
            Self::WorkspaceDirty(message) if message.contains("volume kept:") => f.write_str(
                "Session archived; cleanup is pending. Keep Workspace preserves the files. To discard permanently, use ev close --discard-workspace with this session ID.",
            ),
            Self::WorkspaceDirty(_) => f.write_str(
                "Workspace kept: uncommitted files or unpushed commits prevent cleanup.",
            ),
            Self::Uncertain(message) | Self::Refused { message, .. } => f.write_str(message),
            Self::Failed(error) => error.fmt(f),
        }
    }
}

/// The codes a server answers with before it acted: a refusal with one
/// of them proves nothing was done. Anything else (`unavailable` is what
/// an I/O error after the journal record maps to, an unknown code may be
/// a newer server's) may hide an action that happened.
fn proves_nothing_happened(code: &str) -> bool {
    matches!(
        code,
        "conflict" | "not_found" | "not_controller" | "invalid" | "forbidden"
    )
}

/// The typed reason a close failed.
pub(crate) fn archive_error(error: &Error) -> ArchiveError {
    let message = client_error_text(error);
    match (error, error.code()) {
        (_, Some("not_controller")) => ArchiveError::NotController,
        (_, Some("workspace_dirty")) => ArchiveError::WorkspaceDirty(message.as_ref().into()),
        // a refusal with a code that proves the server did nothing
        (Error::Refused { code, .. }, _) if proves_nothing_happened(code) => {
            ArchiveError::Refused {
                code: code.as_str().into(),
                message: message.as_ref().into(),
            }
        }
        // everything else that can fail after the request left may hide an
        // archive that happened: a lost connection, an answer that is no
        // answer, a refusal without a code (a proxy's) or with one that
        // proves nothing
        (Error::Io(_) | Error::Decode(_) | Error::Refused { .. }, _) => ArchiveError::Uncertain(
            format!("{message}; the archive may have completed")
                .as_str()
                .into(),
        ),
        _ => ArchiveError::Failed(RequestError::new(&message)),
    }
}

/// The typed reason a claim failed: nothing was archived yet.
pub(crate) fn claim_error(error: &Error) -> ArchiveError {
    match error.code() {
        Some("not_controller") => ArchiveError::NotController,
        _ => ArchiveError::Failed(RequestError::new(&client_error_text(error))),
    }
}

/// How an archive of one session went.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ArchiveReport {
    /// The sessions archived, leaves first.
    pub archived: Vec<SessionKey>,
    /// The step that stopped the rest, with why.
    pub stopped: Option<(SessionKey, ArchiveError)>,
    /// How many of the sessions are subagents of the first.
    pub subagents: usize,
}

/// What the user asked to archive.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ArchiveMode {
    /// Take control of sessions another client controls.
    pub claim: bool,
    /// The session whose workspace is discarded with its changes.
    pub discard: Option<SessionKey>,
    pub keep_workspace: bool,
}

/// The sessions a check reads: the directory's, or the listings a
/// refresh just fetched. A parent link names its machine as the server
/// wrote it (lowercase, `local` or empty for the owner), the desk names
/// machines as discovery did, so a lookup falls back to the name
/// compared without case.
pub(crate) struct View {
    rows: Vec<Arc<Summary>>,
    by_key: FxHashMap<SessionKey, usize>,
    by_lower: FxHashMap<(String, Arc<str>), usize>,
    /// The machines that answered, lowercase.
    machines: FxHashSet<String>,
    /// The parent ids that some row names through a machine nobody
    /// lists: a child of a session with that id may hide behind it.
    unlisted: FxHashSet<Arc<str>>,
}

/// Where a session's parent link leads.
pub(crate) enum Parent<'a> {
    /// It has none.
    None,
    /// The parent session.
    Found(&'a Arc<Summary>),
    /// Its machine answered and holds no such session: a true orphan.
    Orphan,
    /// Its machine is not among those that answered: the link cannot be
    /// followed, and a live parent may be there.
    Unlisted,
}

impl View {
    fn new(rows: Vec<Arc<Summary>>, machines: FxHashSet<String>) -> Self {
        let mut by_key = FxHashMap::default();
        let mut by_lower = FxHashMap::default();
        for (at, row) in rows.iter().enumerate() {
            by_key.insert(row.key.clone(), at);
            by_lower.insert(
                (
                    row.key.machine.to_ascii_lowercase(),
                    Arc::clone(&row.key.id),
                ),
                at,
            );
        }
        let mut view = Self {
            rows,
            by_key,
            by_lower,
            machines,
            unlisted: FxHashSet::default(),
        };
        let unlisted = view
            .rows
            .iter()
            .filter_map(|row| match view.parent(row) {
                Parent::Unlisted => row.parent.as_ref().map(|p| Arc::clone(&p.id)),
                _ => None,
            })
            .collect();
        view.unlisted = unlisted;
        view
    }

    /// The directory's sessions.
    pub(crate) fn of(dir: &DirectorySnap) -> Self {
        Self::new(
            dir.rows.iter().map(Arc::clone).collect(),
            dir.machines
                .iter()
                .map(|m| m.name.to_ascii_lowercase())
                .collect(),
        )
    }

    /// The sessions of fresh listings, one per machine.
    pub(crate) fn listed(listings: &[(Arc<str>, Vec<Summary>)]) -> Self {
        Self::new(
            listings
                .iter()
                .flat_map(|(_, sessions)| sessions.iter().cloned().map(Arc::new))
                .collect(),
            listings
                .iter()
                .map(|(name, _)| name.to_ascii_lowercase())
                .collect(),
        )
    }

    pub(crate) fn session(&self, key: &SessionKey) -> Option<&Arc<Summary>> {
        let at = self.by_key.get(key).or_else(|| {
            self.by_lower
                .get(&(key.machine.to_ascii_lowercase(), Arc::clone(&key.id)))
        })?;
        self.rows.get(*at)
    }

    /// Where `summary`'s parent link leads. A link names its machine as the
    /// server wrote it: empty or `local` for the child's own machine, else
    /// a lowercased name, compared here without case.
    pub(crate) fn parent(&self, summary: &Summary) -> Parent<'_> {
        let Some(link) = &summary.parent else {
            return Parent::None;
        };
        let own = link.machine.is_empty() || link.machine.eq_ignore_ascii_case("local");
        let machine = if own {
            &summary.key.machine
        } else {
            &link.machine
        };
        let key = SessionKey {
            machine: Arc::clone(machine),
            id: Arc::clone(&link.id),
        };
        if let Some(found) = self.session(&key) {
            Parent::Found(found)
        } else if self.machines.contains(&machine.to_ascii_lowercase()) {
            Parent::Orphan
        } else {
            Parent::Unlisted
        }
    }
}

/// The children of each session, by key, for a walk of subagent trees.
fn children_of(dir: &View) -> FxHashMap<SessionKey, Vec<Arc<Summary>>> {
    let mut children: FxHashMap<SessionKey, Vec<Arc<Summary>>> = FxHashMap::default();
    for summary in &dir.rows {
        if let Parent::Found(parent) = dir.parent(summary) {
            children
                .entry(parent.key.clone())
                .or_default()
                .push(Arc::clone(summary));
        }
    }
    children
}

/// The sessions an archive of `key` closes, leaves first and `key` last:
/// the subagents that are not archived, on any machine. An archived
/// session is retried alone, since its cleanup must leave active
/// dependents and their control alone.
pub(crate) fn archive_tree(dir: &View, key: &SessionKey) -> Option<Vec<SessionKey>> {
    let root = dir.session(key)?;
    if root.status == SessionStatus::Closed {
        return Some(vec![key.clone()]);
    }
    let children = children_of(dir);
    let mut order = vec![Arc::clone(root)];
    let mut seen: FxHashSet<SessionKey> = FxHashSet::default();
    seen.insert(key.clone());
    let mut at = 0;
    while at < order.len() {
        let parent = Arc::clone(&order[at]);
        for child in children.get(&parent.key).into_iter().flatten() {
            if child.status != SessionStatus::Closed && seen.insert(child.key.clone()) {
                order.push(Arc::clone(child));
            }
        }
        at += 1;
    }
    Some(order.into_iter().rev().map(|s| s.key.clone()).collect())
}

/// Why a deletion cannot be planned at all.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlanRefusal {
    /// A machine does not answer: it could hide a subagent.
    PeerOffline,
    /// A machine was found but has not listed its sessions yet, or
    /// discovery has not found them all: it could hide a subagent or a
    /// live parent.
    PeerNotListed,
    /// The selection holds nothing the directory still lists.
    NothingListed,
}

impl std::fmt::Display for PlanRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::PeerOffline => "Refresh all machines before deleting; a peer is offline",
            Self::PeerNotListed => {
                "Refresh all machines before deleting; a machine has not listed its sessions yet"
            }
            Self::NothingListed => "Session is no longer listed",
        })
    }
}

/// Which records a deletion is asked for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Selection {
    /// These sessions.
    Keys(Vec<SessionKey>),
    /// Every record the library shows, except these.
    Shown { except: Vec<SessionKey> },
}

/// What a deletion would remove, and what it leaves.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeletePlan {
    /// The sessions to delete, leaves first.
    pub targets: Arc<[SessionKey]>,
    /// How many of them are subagents of another target.
    pub subagents: usize,
    /// The selected trees that cannot be deleted safely, each as
    /// `title: reason`.
    pub skipped: Vec<Arc<str>>,
    /// The machines the plan was made against, sorted: a refresh that
    /// finds another set refuses the plan.
    pub machines: Arc<[Arc<str>]>,
    /// What each target was when the reader confirmed: the plan is
    /// frozen, and a target that changed is not deleted.
    pub frozen: Arc<[Frozen]>,
}

/// What identifies a target to the reader: where it runs, what it is
/// under and where it lives.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Frozen {
    pub key: SessionKey,
    pub cwd: Arc<str>,
    pub parent: Option<SessionKey>,
    pub repo: Arc<str>,
}

impl Frozen {
    fn of(summary: &Summary) -> Self {
        Self {
            key: summary.key.clone(),
            cwd: Arc::clone(&summary.cwd),
            parent: summary.parent.clone(),
            repo: summary
                .extra
                .as_ref()
                .and_then(|e| e.archive.as_ref())
                .map_or_else(|| "".into(), |a| Arc::clone(&a.repo)),
        }
    }
}

/// How a deletion went.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeleteReport {
    pub removed: Vec<SessionKey>,
    /// The sessions the server did not delete, with why.
    pub failed: Vec<(SessionKey, DeleteError)>,
    /// How many targets were kept because a child of theirs was.
    pub kept: usize,
    /// The targets never sent: the machine they are on answered
    /// uncertainly before their turn, and may be down for minutes.
    pub unsent: Vec<SessionKey>,
    /// The reason nothing was deleted, when the plan no longer holds.
    pub refused: Option<Arc<str>>,
}

/// Why a session was not deleted.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DeleteError {
    /// The deletion may or may not have happened, as for an archive.
    Uncertain(Arc<str>),
    Refused {
        code: Arc<str>,
        message: Arc<str>,
    },
    Failed(RequestError),
}

impl std::fmt::Display for DeleteError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Uncertain(message) | Self::Refused { message, .. } => f.write_str(message),
            Self::Failed(error) => error.fmt(f),
        }
    }
}

/// The typed reason a delete failed.
pub(crate) fn delete_error(error: &Error) -> DeleteError {
    let message = client_error_text(error);
    match error {
        Error::Refused { code, .. } if proves_nothing_happened(code) => DeleteError::Refused {
            code: code.as_str().into(),
            message: message.as_ref().into(),
        },
        // a lost connection, an answer that is no answer, a refusal
        // without a code (a proxy's) or with one that proves nothing
        Error::Io(_) | Error::Decode(_) | Error::Refused { .. } => DeleteError::Uncertain(
            format!("{message}; the session may have been deleted")
                .as_str()
                .into(),
        ),
        Error::Invalid(_) => DeleteError::Failed(RequestError::new(&message)),
    }
}

const DAMAGED: &str = "Its journal is damaged; repair or remove the file on the server";
const ACTIVE_CHILD: &str = "Active subagent history cannot be deleted; archive it separately first";
const LIVE_PARENT: &str = "Archive the parent session before deleting its subagent";
const UNLISTED_LINK: &str =
    "A parent link names a machine that is not listed; refresh all machines and try again";
const CYCLE: &str = "Subagent cycle; deletion refused";

fn peers_offline(dir: &DirectorySnap) -> bool {
    dir.machines
        .iter()
        .any(|m| matches!(m.status, MachineStatus::Lost(_)))
}

fn damaged(summary: &Summary) -> bool {
    summary
        .extra
        .as_ref()
        .and_then(|e| e.archive.as_ref())
        .is_some_and(|a| a.damaged.is_some())
}

/// Walks the tree under `key` leaves first into `out`; a cycle, a
/// damaged journal and an active session refuse the whole tree.
fn visit(
    key: &SessionKey,
    dir: &View,
    children: &FxHashMap<SessionKey, Vec<Arc<Summary>>>,
    active: &mut FxHashSet<SessionKey>,
    done: &mut FxHashSet<SessionKey>,
    out: &mut Vec<Arc<Summary>>,
) -> Result<(), &'static str> {
    if done.contains(key) {
        return Ok(());
    }
    if !active.insert(key.clone()) {
        return Err(CYCLE);
    }
    let summary = dir.session(key).ok_or("Session is no longer listed")?;
    if damaged(summary) {
        return Err(DAMAGED);
    }
    if summary.status != SessionStatus::Closed {
        return Err(ACTIVE_CHILD);
    }
    // a link that cannot be followed may hide a child of this session, or
    // a live parent of it
    if dir.unlisted.contains(&summary.key.id) || matches!(dir.parent(summary), Parent::Unlisted) {
        return Err(UNLISTED_LINK);
    }
    for child in children.get(key).into_iter().flatten() {
        visit(&child.key, dir, children, active, done, out)?;
    }
    active.remove(key);
    done.insert(key.clone());
    out.push(Arc::clone(summary));
    Ok(())
}

/// Whether a listed session that is not archived started `summary`.
fn live_parent(dir: &View, summary: &Summary) -> bool {
    match dir.parent(summary) {
        Parent::Found(parent) => parent.status != SessionStatus::Closed,
        Parent::Unlisted => true,
        Parent::None | Parent::Orphan => false,
    }
}

/// What deleting `selection` would remove. Each selected tree is staged
/// apart, so a refusal never leaks part of it into the plan.
pub(crate) fn plan_delete(
    dir: &DirectorySnap,
    peers: Option<&[Arc<str>]>,
    shown: &ArchiveSnap,
    selection: &Selection,
) -> Result<DeletePlan, PlanRefusal> {
    // every machine the source knows must have listed: one that has not
    // could hold a live parent or a child of a target
    let Some(peers) = peers else {
        return Err(PlanRefusal::PeerNotListed);
    };
    if peers_offline(dir) {
        return Err(PlanRefusal::PeerOffline);
    }
    if peers
        .iter()
        .any(|name| !dir.machines.iter().any(|m| m.name == *name))
    {
        return Err(PlanRefusal::PeerNotListed);
    }
    let machines = machine_names(
        dir.machines
            .iter()
            .map(|m| Arc::clone(&m.name))
            .chain(peers.iter().cloned()),
    );
    let view = View::of(dir);
    let dir = &view;
    let roots: Vec<SessionKey> = match selection {
        Selection::Keys(keys) => keys.clone(),
        Selection::Shown { except } => {
            let except: FxHashSet<&SessionKey> = except.iter().collect();
            shown
                .rows
                .iter()
                .map(|r| &r.summary.key)
                .filter(|key| !except.contains(key))
                .cloned()
                .collect()
        }
    };
    let children = children_of(dir);
    let mut targets: Vec<Arc<Summary>> = Vec::new();
    let mut taken: FxHashSet<SessionKey> = FxHashSet::default();
    let mut skipped: Vec<Arc<str>> = Vec::new();
    for key in &roots {
        let mut tree = Vec::new();
        let result = visit(
            key,
            dir,
            &children,
            &mut FxHashSet::default(),
            &mut FxHashSet::default(),
            &mut tree,
        )
        .and_then(|()| {
            if tree.iter().any(|t| live_parent(dir, t)) {
                Err(LIVE_PARENT)
            } else {
                Ok(())
            }
        });
        match result {
            Ok(()) => {
                for target in tree {
                    if taken.insert(target.key.clone()) {
                        targets.push(target);
                    }
                }
            }
            Err(reason) => {
                // a reader knows sessions by title, not by id
                let name = dir
                    .session(key)
                    .map(|s| s.title.trim())
                    .filter(|title| !title.is_empty())
                    .map_or_else(|| short(&key.id), str::to_owned);
                skipped.push(format!("{name}: {reason}").as_str().into());
            }
        }
    }
    if targets.is_empty() && skipped.is_empty() {
        return Err(PlanRefusal::NothingListed);
    }
    let subagents = targets
        .iter()
        .filter(|t| matches!(dir.parent(t), Parent::Found(p) if taken.contains(&p.key)))
        .count();
    Ok(DeletePlan {
        frozen: targets.iter().map(|t| Frozen::of(t)).collect(),
        targets: targets.into_iter().map(|t| t.key.clone()).collect(),
        subagents,
        skipped,
        machines,
    })
}

/// The names of machines, sorted and once each.
pub(crate) fn machine_names(names: impl Iterator<Item = Arc<str>>) -> Arc<[Arc<str>]> {
    let mut names: Vec<Arc<str>> = names.collect();
    names.sort();
    names.dedup();
    names.into()
}

/// The first eight characters of an id.
fn short(id: &str) -> String {
    id.chars().take(8).collect()
}

/// Whether what a refresh found still says what the reader confirmed:
/// the same machines, each target as it was (where it runs, what it is
/// under, its repository), nothing resumed, no subagent that appeared
/// under a target, no live parent that holds one. It never widens the
/// plan: a change that would alter the targets refuses it, and the
/// reader asks again.
pub(crate) fn recheck(
    dir: &View,
    machines: &[Arc<str>],
    plan: &DeletePlan,
) -> Result<(), Arc<str>> {
    if *machines != *plan.machines {
        return Err("The machines changed; no sessions deleted. Refresh and confirm again".into());
    }
    let planned: FxHashSet<&SessionKey> = plan.targets.iter().collect();
    // what happened to the targets first: a parent that was resumed is
    // the reason its archived children now have a live parent
    for frozen in plan.frozen.iter() {
        let Some(summary) = dir.session(&frozen.key) else {
            return Err("Session tree changed; refresh and confirm again".into());
        };
        if summary.status != SessionStatus::Closed {
            return Err("An archived session was resumed; refresh and confirm again".into());
        }
        if Frozen::of(summary) != *frozen {
            return Err("Session tree changed; refresh and confirm again".into());
        }
    }
    for key in plan.targets.iter() {
        if dir.session(key).is_some_and(|s| live_parent(dir, s)) {
            return Err(LIVE_PARENT.into());
        }
    }
    for summary in &dir.rows {
        // a link nobody can follow that names a target's id may be a child
        let child_of_target = match dir.parent(summary) {
            Parent::Found(p) => planned.contains(&p.key),
            Parent::Unlisted => summary
                .parent
                .as_ref()
                .is_some_and(|p| plan.targets.iter().any(|t| t.id == p.id)),
            Parent::None | Parent::Orphan => false,
        };
        if child_of_target && !planned.contains(&summary.key) {
            return Err(
                "A new subagent appeared; no sessions deleted. Refresh and confirm again".into(),
            );
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn refused(code: &str, text: &str) -> Error {
        Error::Refused {
            status: 409,
            code: code.into(),
            text: text.into(),
        }
    }

    #[test]
    fn an_error_that_can_only_arise_after_the_server_acted_is_uncertain() {
        let lost = Error::Io(std::io::Error::other("connection reset"));
        let garbled = Error::Decode("not json".into());
        let proxy = refused("", "bad gateway");
        for error in [&lost, &garbled, &proxy] {
            assert!(matches!(archive_error(error), ArchiveError::Uncertain(_)));
            assert!(matches!(delete_error(error), DeleteError::Uncertain(_)));
        }
        // a refusal with the server's own code proves it did nothing
        assert_eq!(
            archive_error(&refused("not_controller", "x")),
            ArchiveError::NotController
        );
        assert!(matches!(
            archive_error(&refused("workspace_dirty", "x")),
            ArchiveError::WorkspaceDirty(_)
        ));
        // the codes a server sends before it acts mean it did nothing
        for code in [
            "conflict",
            "not_found",
            "not_controller",
            "invalid",
            "forbidden",
        ] {
            assert!(
                matches!(
                    delete_error(&refused(code, "x")),
                    DeleteError::Refused { .. }
                ),
                "{code}"
            );
        }
        // `unavailable` is what an I/O error after the journal record maps
        // to, and an unknown code proves nothing: both are uncertain
        for code in ["unavailable", "something_new"] {
            assert!(
                matches!(delete_error(&refused(code, "x")), DeleteError::Uncertain(_)),
                "{code}"
            );
            assert!(
                matches!(
                    archive_error(&refused(code, "x")),
                    ArchiveError::Uncertain(_)
                ),
                "{code}"
            );
        }
        // a claim that fails archived nothing
        assert!(matches!(claim_error(&lost), ArchiveError::Failed(_)));
    }
}
