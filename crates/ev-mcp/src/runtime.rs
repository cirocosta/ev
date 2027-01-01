use crate::{
    Config, Entry, MAX_ARGUMENTS, Result, check_cancel, err,
    idle::{Kept, POOL, Pool},
    transport::{Connection, Failure},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{
        Mutex, PoisonError,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    thread,
    time::Instant,
};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct ToolDefinition {
    pub name: String,
    pub description: String,
    pub parameters: Value,
}
#[derive(Clone, Debug, Serialize)]
pub struct Match {
    pub server: String,
    pub remote_name: String,
    pub description: String,
}
#[derive(Clone, Debug, Serialize)]
pub struct Health {
    pub server: String,
    pub status: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub error: String,
    /// At most 16 tools that cannot be offered, and why.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub skipped: BTreeMap<String, String>,
    /// How many tools cannot be offered, `skipped` naming only some.
    #[serde(skip_serializing_if = "is_zero")]
    pub skipped_total: usize,
}
#[allow(clippy::trivially_copy_pass_by_ref)] // serde passes a reference.
fn is_zero(count: &usize) -> bool {
    *count == 0
}
#[derive(Clone, Debug)]
pub struct ToolResult {
    pub text: String,
    pub failed: bool,
    /// The server's `structuredContent`.
    pub data: Option<Value>,
    /// The PNG, JPEG, and GIF images it returned, in order.
    pub images: Vec<Vec<u8>>,
}
/// An in-process catalog owned by ev, not by MCP configuration.
pub trait Builtin: Send + Sync {
    fn name(&self) -> &'static str;
    fn tools(&self) -> BTreeMap<String, ToolDefinition>;
    /// Whether this tool may run alongside other independent reads.
    fn independent_read(&self, _tool: &str) -> bool {
        false
    }
    /// What the call would do, told without waiting on anything.
    fn effect(&self, tool: &str, args: &Value) -> Result<Option<String>>;
    fn call(&self, tool: &str, args: &Value, cancel: &AtomicBool) -> Result<ToolResult>;
}

#[derive(Clone)]
struct Selection {
    server: String,
    entry: Option<Entry>,
    remote: String,
    spec: ToolDefinition,
}
impl Selection {
    fn offered(&self) -> ToolDefinition {
        if self.entry.is_some() {
            crate::schema::offered(&self.spec)
        } else {
            self.spec.clone()
        }
    }
}
/// How many servers connect at once. Each has its own startup timeout, which
/// too many starting together could outlast on a small machine.
const CONNECTING: usize = 8;
/// What a server needs of its manager to connect.
struct Turn<'a> {
    config: &'a Config,
    environment: &'a BTreeMap<String, String>,
    pool: &'static Pool,
    owner: u64,
}
struct Peer {
    entry: Entry,
    connection: Option<Connection>,
    attempted: bool,
    /// Whether this turn already started a server again that died between
    /// calls; one that keeps dying is not started for every call.
    revived: bool,
    failure: Option<String>,
    last: Option<String>,
    tools: Option<Catalog>,
}
impl Peer {
    fn list(&mut self, pool: &'static Pool, owner: u64, cancel: &AtomicBool) -> Result<Catalog> {
        let connection = self.connection.as_mut().expect("ready connection");
        let error = match catalog(connection, &self.entry, cancel) {
            Ok(tools) => {
                connection.unlisted = false;
                return Ok(tools);
            }
            Err(error) => error,
        };
        if connection.auth_rejected {
            self.failure = Some(error.to_string());
        }
        // a slow process gets a second try. a cancelled wait tells us
        // nothing about the process, and HTTP has no process to restart.
        if self.entry.transport != "stdio" || matches!(error, crate::Error::Cancelled(_)) {
            return Err(error);
        }
        if !std::mem::replace(&mut connection.unlisted, true) {
            return Err(error);
        }
        pool.retire(owner, self.connection.take().expect("ready connection"));
        let error = format!("{error}; ev starts it again next turn");
        self.failure = Some(format!("MCP server {}: {error}", self.entry.name));
        Err(err(error))
    }
    /// Connect to the server if it is not, and list its tools if they
    /// are unknown or changed; returns whether it listed them.
    fn ready(&mut self, turn: &Turn<'_>, cancel: &AtomicBool) -> Result<bool> {
        check_cancel(cancel)?;
        turn.config.revalidate(&self.entry)?;
        if !self.attempted
            && let Some(kept) = turn.pool.take(turn.owner, &self.entry.name)
        {
            if same(&self.entry, &kept.entry) {
                self.attempted = true;
                self.connection = Some(kept.connection);
                // an HTTP server cannot say its list changed, so each
                // turn lists it once again.
                self.tools = kept.tools.filter(|_| self.entry.transport != "http");
            } else {
                turn.pool.retire(turn.owner, kept.connection);
            }
        }
        // a server that exited between calls ran nothing of the next one,
        // so starting it again repeats nothing; an uncertain call already
        // left a failure that keeps it closed this turn.
        if !self.revived
            && self.failure.is_none()
            && self.connection.as_mut().is_some_and(Connection::exited)
        {
            self.revived = true;
            if let Some(dead) = self.connection.take() {
                turn.pool.retire(turn.owner, dead);
            }
            self.tools = None;
            self.attempted = false;
        }
        if !self.attempted {
            self.attempted = true;
            match Connection::connect(
                turn.config,
                &self.entry,
                &turn.config.workspace,
                turn.environment,
                cancel,
            ) {
                Ok(connection) => self.connection = Some(connection),
                Err(error) => {
                    self.failure = Some(format!(
                        "MCP server {}: {error}; ev connects again next turn",
                        self.entry.name
                    ));
                }
            }
        }
        if let Some(error) = &self.failure {
            return Err(err(error));
        }
        let connection = self
            .connection
            .as_mut()
            .ok_or_else(|| err("MCP connection unavailable"))?;
        connection.pending_notifications(cancel)?;
        let listing = self.tools.is_none() || connection.dirty;
        if listing {
            connection.dirty = false;
            // a failed listing leaves no list the server said is stale.
            self.tools = None;
            self.tools = Some(self.list(turn.pool, turn.owner, cancel)?);
        }
        self.last = None;
        Ok(listing)
    }
}
#[derive(Default)]
pub(crate) struct Catalog {
    tools: BTreeMap<String, ToolDefinition>,
    checks_output: BTreeSet<String>,
    /// Listed tools a model request could not carry, and why.
    skipped: BTreeMap<String, String>,
}

/// A session's native turns own this manager in turn. Creation performs no
/// disk or network work. Between turns its started servers wait in a
/// pool, which stops them once idle; a turn takes a server back at its
/// first use, if its definition and trust did not change.
pub struct Manager {
    /// Names this manager's servers in the pool.
    id: u64,
    pool: &'static Pool,
    config: Config,
    environment: BTreeMap<String, String>,
    peers: BTreeMap<String, Peer>,
    builtin: Option<std::sync::Arc<dyn Builtin>>,
    /// Selections in the order they were made; a model request lists
    /// tools in this order, so a new selection only adds to the end.
    pending: Vec<Selection>,
    active: Vec<Selection>,
    loaded: bool,
    problem: Option<String>,
    closed: bool,
    omitted: usize,
}
impl Manager {
    pub fn new(config: Config, environment: BTreeMap<String, String>) -> Self {
        Self::with_pool(config, environment, &POOL)
    }
    fn with_pool(
        config: Config,
        environment: BTreeMap<String, String>,
        pool: &'static Pool,
    ) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        Self {
            id: NEXT.fetch_add(1, Ordering::Relaxed),
            pool,
            config,
            environment,
            peers: BTreeMap::new(),
            builtin: None,
            pending: Vec::new(),
            active: Vec::new(),
            loaded: false,
            problem: None,
            closed: false,
            omitted: 0,
        }
    }
    pub fn set_builtin(&mut self, builtin: std::sync::Arc<dyn Builtin>) {
        self.builtin = Some(builtin);
    }

    fn builtin(&self, name: &str) -> Option<&dyn Builtin> {
        self.builtin
            .as_deref()
            .filter(|builtin| builtin.name() == name)
    }

    fn load(&mut self) -> Result<()> {
        if self.closed {
            return Err(err("MCP turn is closed"));
        }
        if self.loaded {
            return self
                .problem
                .as_ref()
                .map_or(Ok(()), |s| Err(err(s.clone())));
        }
        self.loaded = true;
        let result: Result<()> = (|| {
            self.config.workspace = self.config.canonical_workspace()?;
            for entry in self.config.usable()? {
                if entry.authorized() && self.builtin(&entry.name).is_none() {
                    self.peers.insert(
                        entry.name.clone(),
                        Peer {
                            entry,
                            connection: None,
                            attempted: false,
                            revived: false,
                            failure: None,
                            last: None,
                            tools: None,
                        },
                    );
                }
            }
            Ok(())
        })();
        // a kept server whose definition or trust changed, or that is
        // gone, stops; the others wait in the pool for their next use.
        let peers = &self.peers;
        self.pool.retain(self.id, |kept| {
            result.is_ok() && peers.get(&kept.name).is_some_and(|p| same(&p.entry, kept))
        });
        if let Err(error) = &result {
            self.problem = Some(error.to_string());
        }
        result
    }
    pub fn available(&mut self) -> bool {
        let loaded = self.load();
        !self.closed && (self.builtin.is_some() || !self.peers.is_empty() || loaded.is_err())
    }
    /// Make server `name` ready; see [`Peer::ready`].
    fn ready(&mut self, name: &str, cancel: &AtomicBool) -> Result<bool> {
        check_cancel(cancel)?;
        let turn = Turn {
            config: &self.config,
            environment: &self.environment,
            pool: self.pool,
            owner: self.id,
        };
        self.peers
            .get_mut(name)
            .ok_or_else(|| err("MCP server unavailable or not trusted"))?
            .ready(&turn, cancel)
    }
    /// Make the servers that `wanted` names ready at the same time, so that
    /// a slow one doesn't hold up the others. Each keeps its own error.
    fn ready_all(&mut self, wanted: impl Fn(&Peer) -> bool, cancel: &AtomicBool) -> Result<()> {
        let turn = Turn {
            config: &self.config,
            environment: &self.environment,
            pool: self.pool,
            owner: self.id,
        };
        let peers: Vec<_> = self.peers.values_mut().filter(|p| wanted(p)).collect();
        let helpers = peers.len().min(CONNECTING).saturating_sub(1);
        let peers = Mutex::new(peers.into_iter());
        let connect = || {
            loop {
                let next = peers.lock().unwrap_or_else(PoisonError::into_inner).next();
                let Some(peer) = next else { return };
                if let Err(error) = peer.ready(&turn, cancel) {
                    peer.last = Some(error.to_string());
                }
            }
        };
        thread::scope(|scope| {
            for _ in 0..helpers {
                // this thread readies what a helper that cannot start would.
                let _ = thread::Builder::new().spawn_scoped(scope, connect);
            }
            connect();
        });
        check_cancel(cancel)
    }
    pub fn search(&mut self, query: &str, cancel: &AtomicBool) -> Result<Vec<Match>> {
        self.search_in(query, None, cancel)
    }
    /// Search `server` alone, or every server without one. The others are
    /// not contacted, so a slow one cannot hold the answer.
    pub fn search_in(
        &mut self,
        query: &str,
        server: Option<&str>,
        cancel: &AtomicBool,
    ) -> Result<Vec<Match>> {
        check_cancel(cancel)?;
        let wanted = |name: &str| server.is_none_or(|server| server == name);
        let loaded = self.load();
        let builtin = self.builtin.clone().filter(|b| wanted(b.name()));
        if builtin.is_none() || self.closed {
            loaded?;
        }
        if let Some(server) = server
            && builtin.is_none()
            && !self.peers.contains_key(server)
        {
            return Err(err("MCP server unavailable or not trusted"));
        }
        let mut documents = Vec::new();
        if let Some(builtin) = builtin {
            for (remote_name, spec) in builtin.tools() {
                documents.push((
                    Match {
                        server: builtin.name().into(),
                        remote_name,
                        description: spec.description,
                    },
                    spec.parameters,
                ));
            }
        }
        for peer in self.peers.values_mut() {
            // an explicit search refreshes HTTP catalogs without a background GET stream.
            if wanted(&peer.entry.name) && peer.entry.transport == "http" {
                peer.tools = None;
            }
        }
        self.ready_all(|peer| wanted(&peer.entry.name), cancel)?;
        for (name, peer) in &self.peers {
            if !wanted(name) || peer.last.is_some() {
                continue;
            }
            let catalog = peer.tools.as_ref().expect("ready catalog");
            for (remote, spec) in &catalog.tools {
                documents.push((
                    Match {
                        server: name.clone(),
                        remote_name: remote.clone(),
                        description: spec.description.clone(),
                    },
                    spec.parameters.clone(),
                ));
            }
        }
        let (items, omitted) = rank_matches(documents, query);
        self.omitted = omitted;
        Ok(items)
    }
    /// A configuration error that may coexist with built-in search results.
    pub fn configuration_error(&self) -> Option<&str> {
        self.problem.as_deref()
    }

    /// How many matches the last search left out to keep its reply bounded.
    pub fn omitted(&self) -> usize {
        self.omitted
    }
    pub fn select(
        &mut self,
        server: &str,
        remote: &str,
        cancel: &AtomicBool,
    ) -> Result<ToolDefinition> {
        check_cancel(cancel)?;
        if self.closed {
            return Err(err("MCP turn is closed"));
        }
        if let Some(builtin) = self.builtin(server) {
            let mut tools = builtin.tools();
            let spec = tools
                .remove(remote)
                .ok_or_else(|| unknown_tool(remote, tools.keys().map(String::as_str)))?;
            self.admit(Selection {
                server: server.into(),
                entry: None,
                remote: remote.into(),
                spec: spec.clone(),
            })?;
            return Ok(spec);
        }
        self.load()?;
        self.ready(server, cancel)?;
        let peer = &self.peers[server];
        let catalog = peer.tools.as_ref().expect("ready catalog");
        let Some(spec) = catalog.tools.get(remote).cloned() else {
            return Err(catalog.skipped.get(remote).map_or_else(
                || unknown_tool(remote, catalog.tools.keys().map(String::as_str)),
                |why| err(format!("MCP tool {remote} cannot be offered: {why}")),
            ));
        };
        let selection = Selection {
            server: server.into(),
            entry: Some(peer.entry.clone()),
            remote: remote.into(),
            spec: spec.clone(),
        };
        self.admit(selection)?;
        Ok(spec)
    }
    /// Select again what the session's log records, without connecting: the
    /// first call checks the schema against the server, as every call does.
    pub fn restore(&mut self, server: &str, remote: &str, spec: ToolDefinition) -> Result<()> {
        if let Some(builtin) = self.builtin(server) {
            let spec = builtin
                .tools()
                .remove(remote)
                .ok_or_else(|| err("built-in MCP tool no longer exists"))?;
            return self.admit(Selection {
                server: server.into(),
                entry: None,
                remote: remote.into(),
                spec,
            });
        }
        self.load()?;
        let peer = self
            .peers
            .get(server)
            .ok_or_else(|| err("MCP server unavailable or not trusted"))?;
        if spec.name != tool_name(server, remote) {
            return Err(err("MCP selection does not name its tool"));
        }
        let selection = Selection {
            server: server.into(),
            entry: Some(peer.entry.clone()),
            remote: remote.into(),
            spec,
        };
        self.admit(selection)
    }
    fn admit(&mut self, selection: Selection) -> Result<()> {
        // a pending selection replaces the active one with the same name.
        // both the journaled specs and the expanded offer must fit.
        let all: BTreeMap<_, _> = self
            .active
            .iter()
            .chain(&self.pending)
            .chain([&selection])
            .map(|s| (&s.spec.name, s))
            .collect();
        let stored: Vec<_> = all.values().map(|s| &s.spec).collect();
        if serde_json::to_vec(&stored)?.len() > 256 << 10 {
            return Err(err("MCP selected schema limit exceeded"));
        }
        let offered: Vec<_> = all.into_values().map(Selection::offered).collect();
        if serde_json::to_vec(&offered)?.len() > 256 << 10 {
            return Err(err("MCP selected schema limit exceeded"));
        }
        place(&mut self.pending, selection);
        Ok(())
    }
    /// Call only when constructing the next model request, after current calls settle.
    pub fn definitions(&mut self) -> Vec<ToolDefinition> {
        if self.closed {
            return Vec::new();
        }
        for selection in std::mem::take(&mut self.pending) {
            place(&mut self.active, selection);
        }
        // a server that is no longer usable takes its tools away.
        if self.loaded {
            let peers = &self.peers;
            self.active
                .retain(|s| s.entry.is_none() || peers.contains_key(&s.server));
        }
        self.active.iter().map(Selection::offered).collect()
    }
    pub fn lookup(&self, name: &str) -> Option<(&str, &str)> {
        if self.closed {
            return None;
        }
        self.active
            .iter()
            .find(|s| s.spec.name == name)
            .map(|s| (s.server.as_str(), s.remote.as_str()))
    }

    pub fn builtin_effect(&self, name: &str, args: &Value) -> Option<Result<Option<String>>> {
        let (server, tool) = self.lookup(name)?;
        Some(self.builtin(server)?.effect(tool, args))
    }

    pub fn builtin_independent_read(&self, name: &str) -> bool {
        self.lookup(name).is_some_and(|(server, tool)| {
            self.builtin(server)
                .is_some_and(|builtin| builtin.independent_read(tool))
        })
    }

    /// Admit selected built-in reads for execution outside the manager lock.
    /// Group eligibility is narrower: a watch releases the lock but is not grouped.
    pub fn builtin_call(
        &self,
        name: &str,
        args: &Value,
    ) -> Option<Result<impl FnOnce(&AtomicBool) -> Result<ToolResult> + use<>>> {
        let (server, tool) = self.lookup(name)?;
        let builtin = self
            .builtin
            .as_ref()
            .filter(|builtin| builtin.name() == server)?;
        if let Err(error) = check_object(args) {
            return Some(Err(error));
        }
        if !matches!(builtin.effect(tool, args), Ok(None)) {
            return None;
        }
        let (builtin, tool, args) = (builtin.clone(), tool.to_owned(), args.clone());
        Some(Ok(move |cancel: &AtomicBool| {
            check_cancel(cancel)?;
            builtin.call(&tool, &args, cancel)
        }))
    }

    pub fn call(&mut self, name: &str, args: &Value, cancel: &AtomicBool) -> Result<ToolResult> {
        check_object(args)?;
        if let Some((builtin, tool)) = self
            .lookup(name)
            .and_then(|(server, tool)| Some((self.builtin(server)?, tool)))
        {
            check_cancel(cancel)?;
            return builtin.call(tool, args, cancel);
        }
        let selected = self
            .active
            .iter()
            .find(|s| s.spec.name == name)
            .filter(|_| !self.closed)
            .ok_or_else(|| err("MCP tool was not advertised; select it for the next request"))?
            .clone();
        let server = &selected.server;
        let Some(entry) = &selected.entry else {
            return Err(err("built-in MCP server unavailable"));
        };
        self.load()?;
        let listed = self
            .ready(server, cancel)
            .map_err(|e| err(format!("{e}; the call was not sent")))?;
        self.config.revalidate(entry)?;
        let peer = self.peers.get_mut(server).expect("selected peer");
        let offers = |tools: &Option<Catalog>| {
            tools.as_ref().and_then(|c| c.tools.get(&selected.remote)) == Some(&selected.spec)
        };
        // a stdio list stays until the server says it changed, and a call
        // that finds its tool missing or different lists again to be
        // sure. an HTTP server has no channel here to say so, and its
        // calls list first as before.
        if !listed && (peer.entry.transport == "http" || !offers(&peer.tools)) {
            let listed = peer
                .list(self.pool, self.id, cancel)
                .map_err(|e| err(format!("MCP server {server}: {e}; the call was not sent")))?;
            peer.tools = Some(listed);
        }
        if !offers(&peer.tools) {
            return Err(err(format!(
                "MCP server {server}: tool schema changed; inspect configuration and reselect the tool",
            )));
        }
        check_arguments(&selected.spec, args)?;
        self.config.revalidate(entry)?;
        let connection = peer.connection.as_mut().expect("ready connection");
        let failure = match connection.call(
            json!({"name":selected.remote,"arguments":args}),
            peer.tools
                .as_ref()
                .is_some_and(|catalog| catalog.checks_output.contains(&selected.remote)),
            peer.entry.server.operation_timeout(),
            cancel,
        ) {
            Ok(result) => return project_result(&result),
            Err(failure) => failure,
        };
        let ended = CallFailure::of(failure, server, connection.auth_rejected);
        if !ended.retire {
            return Err(err(ended.message));
        }
        if let Some(closed) = peer.connection.take() {
            self.pool.retire(self.id, closed);
        }
        peer.failure = Some(match ended.recovery {
            Some(reason) => format!("MCP server {server}: {reason}"),
            None => format!(
                "MCP server {server}: connection closed after an earlier call failed; ev connects again next turn"
            ),
        });
        Err(err(ended.message))
    }
    pub fn health(&self) -> Vec<Health> {
        self.peers
            .iter()
            .map(|(name, peer)| Health {
                server: name.clone(),
                status: if peer.failure.is_some() {
                    "connection failed"
                } else if peer.last.is_some() {
                    "unavailable"
                } else if peer.connection.is_some() {
                    "connected"
                } else {
                    "not connected"
                }
                .into(),
                error: peer
                    .failure
                    .as_ref()
                    .or(peer.last.as_ref())
                    .cloned()
                    .unwrap_or_default(),
                // a search reply carries this, so a server cannot grow it.
                skipped: peer
                    .tools
                    .iter()
                    .flat_map(|catalog| catalog.skipped.iter().take(16))
                    .map(|(name, why)| (name.clone(), why.clone()))
                    .collect(),
                skipped_total: peer
                    .tools
                    .as_ref()
                    .map_or(0, |catalog| catalog.skipped.len()),
            })
            .collect()
    }
    pub fn probe(&mut self, cancel: &AtomicBool) -> Result<Vec<Health>> {
        check_cancel(cancel)?;
        self.load()?;
        self.ready_all(|_| true, cancel)?;
        Ok(self.health())
    }
    /// Stop every server of this manager before returning, and forget
    /// the selections.
    pub fn close(&mut self) {
        self.closed = true;
        let connections = std::mem::take(&mut self.peers)
            .into_values()
            .filter_map(|p| p.connection)
            .collect();
        self.pool.close(self.id, connections);
        self.pending.clear();
        self.active.clear();
    }
    /// End a turn: refuse calls until `renew`, keep the tools selected so
    /// far, and leave the started servers in the pool, which stops them
    /// once idle for [`crate::idle::IDLE`]. Nothing waits here.
    pub fn pause(&mut self) {
        self.closed = true;
        for peer in std::mem::take(&mut self.peers).into_values() {
            let Some(connection) = peer.connection else {
                continue;
            };
            // a failed server connects again next turn, as its error says.
            if peer.failure.is_some() || connection.auth_rejected {
                self.pool.retire(self.id, connection);
                continue;
            }
            self.pool.park(
                self.id,
                Kept {
                    entry: peer.entry,
                    connection,
                    tools: peer.tools,
                    used: Instant::now(),
                },
            );
        }
    }
    /// Start the next turn: read the configuration again, and offer the
    /// tools selected so far while their servers stay usable. A model
    /// request lists the tools before the conversation, so a list that
    /// changes misses the provider's prompt cache.
    pub fn renew(&mut self) {
        self.pause();
        self.loaded = false;
        self.problem = None;
        self.closed = false;
    }
}
impl Drop for Manager {
    fn drop(&mut self) {
        self.close();
    }
}
fn unknown_tool<'a>(remote: &str, names: impl Iterator<Item = &'a str>) -> crate::Error {
    err(nearest(remote, names).map_or_else(
        || "MCP tool not found; this server lists no selectable tools".into(),
        |name| format!("MCP tool not found; nearest tool is {name:?}"),
    ))
}

/// the closest candidate by character edit distance, breaking ties by name.
pub fn nearest<'a>(value: &str, names: impl Iterator<Item = &'a str>) -> Option<&'a str> {
    let input: Vec<_> = value.chars().take(128).collect();
    names.min_by_key(|name| {
        let mut row: Vec<_> = (0..=input.len()).collect();
        for c in name.chars() {
            let mut diagonal = row[0];
            row[0] += 1;
            for (j, &d) in input.iter().enumerate() {
                let old = row[j + 1];
                row[j + 1] = (old + 1)
                    .min(row[j] + 1)
                    .min(diagonal + usize::from(c != d));
                diagonal = old;
            }
        }
        (row[input.len()], *name)
    })
}

/// Whether a kept server still serves `entry`: what revalidation compares.
fn same(entry: &Entry, kept: &Entry) -> bool {
    entry.name == kept.name && entry.source == kept.source && entry.fingerprint == kept.fingerprint
}
/// The most pages, tools and bytes of descriptions and schemas that a
/// server's catalog may have.
const CATALOG_PAGES: usize = 32;
const CATALOG_TOOLS: usize = 1024;
const CATALOG_BYTES: usize = 1 << 20;

fn catalog(connection: &mut Connection, entry: &Entry, cancel: &AtomicBool) -> Result<Catalog> {
    let mut listing = Listing::default();
    let mut cursors = BTreeSet::new();
    let mut params = json!({});
    for _ in 0..CATALOG_PAGES {
        let result = connection.request(
            "tools/list",
            params,
            entry.server.operation_timeout(),
            cancel,
        )?;
        let page = result
            .get("tools")
            .and_then(Value::as_array)
            .ok_or_else(|| err("MCP catalog omitted tools"))?;
        for tool in page {
            listing.add(&entry.name, tool)?;
        }
        let next = result.get("nextCursor").and_then(Value::as_str);
        let Some(next) = next.filter(|cursor| !cursor.is_empty()) else {
            return Ok(listing.catalog);
        };
        if !cursors.insert(next.to_owned()) {
            return Err(err("repeated MCP catalog cursor"));
        }
        params = json!({"cursor":next});
    }
    Err(err("MCP catalog page limit exceeded"))
}

/// What a failed call tells the model, and what becomes of its connection.
struct CallFailure {
    message: String,
    /// Close the connection: the next turn needs a new one.
    retire: bool,
    /// Why the server cannot be used until its credentials change, if the
    /// call was refused for them.
    recovery: Option<crate::Error>,
}
impl CallFailure {
    fn of(failure: Failure, server: &str, auth_rejected: bool) -> Self {
        let warning = "the call may have taken effect; check its outcome before repeating it";
        let (message, retire, recovery) = match failure {
            Failure::Refused(reason) | Failure::MaybeExpired(reason) => {
                let message = format!("MCP server {server} refused the call: {reason}");
                (message, false, None)
            }
            Failure::Unauthorized { reason, recovery } => {
                let message = format!("MCP server {server} refused the call: {reason}");
                (message, true, Some(recovery))
            }
            Failure::Reported { reason, retire } => {
                let message = format!("MCP server {server} returned an error: {reason}; {warning}");
                (message, retire, None)
            }
            Failure::NotSent(reason) => {
                let message = format!("MCP server {server}: {reason}; the call was not sent");
                (message, true, auth_rejected.then_some(reason))
            }
            Failure::Expired(reason) => {
                let message = format!("MCP server {server}: {reason}; the call was not sent");
                (message, true, None)
            }
            Failure::Unknown(reason) | Failure::HttpErrorReply { reason, .. } => {
                let message = format!("MCP server {server}: call failed: {reason}; {warning}");
                (message, true, None)
            }
        };
        Self {
            message,
            retire,
            recovery,
        }
    }
}
/// The tools of a server as its pages arrive.
#[derive(Default)]
struct Listing {
    catalog: Catalog,
    names: BTreeSet<String>,
    bytes: usize,
}
impl Listing {
    fn add(&mut self, server: &str, tool: &Value) -> Result<()> {
        let remote = tool
            .get("name")
            .and_then(Value::as_str)
            .filter(|n| !n.is_empty() && n.len() <= 1024)
            .ok_or_else(|| err("invalid MCP tool name"))?;
        // a skipped tool still counts, so it can neither hide a duplicate
        // nor grow the catalog without bound.
        let name = tool_name(server, remote);
        if !self.names.insert(name.clone()) {
            return Err(err("duplicate MCP tool"));
        }
        let Catalog {
            tools,
            checks_output,
            skipped,
        } = &mut self.catalog;
        if tools.len() + skipped.len() >= CATALOG_TOOLS {
            return Err(err("MCP catalog limit exceeded"));
        }
        let Some(parameters) = tool.get("inputSchema").filter(|s| describes_object(s)) else {
            skipped.insert(remote.into(), "its schema must describe an object".into());
            return Ok(());
        };
        let description = tool.get("description").and_then(Value::as_str);
        let description = description.unwrap_or_default();
        let schema_size = serde_json::to_vec(parameters)?.len();
        if description.len() > 16 << 10 || schema_size > 128 << 10 {
            skipped.insert(
                remote.into(),
                "its description or schema is too large".into(),
            );
            return Ok(());
        }
        self.bytes += schema_size + description.len();
        if self.bytes > CATALOG_BYTES {
            return Err(err("MCP catalog limit exceeded"));
        }
        if tool.get("outputSchema").is_some() {
            checks_output.insert(remote.into());
        }
        tools.insert(
            remote.into(),
            ToolDefinition {
                name,
                description: description.into(),
                parameters: parameters.clone(),
            },
        );
        Ok(())
    }
}

/// Whether a tool's schema takes an object, by its type or, without one, by
/// what it refers to or chooses from.
fn describes_object(schema: &Value) -> bool {
    schema.is_object()
        && match schema.get("type") {
            Some(kind) => kind == "object",
            None => {
                schema["$ref"].is_string()
                    || schema["oneOf"]
                        .as_array()
                        .is_some_and(|choices| !choices.is_empty())
            }
        }
}
/// Selecting a listed tool again keeps its place, live and after a reload, so
/// the tool list and the cached prompt prefix after it stay the same.
fn place(list: &mut Vec<Selection>, selection: Selection) {
    match list.iter_mut().find(|s| s.spec.name == selection.spec.name) {
        Some(listed) => *listed = selection,
        None => list.push(selection),
    }
}
fn restates(value: &Value, text: &str) -> bool {
    value.as_str() == Some(text) || serde_json::from_str::<Value>(text).is_ok_and(|t| t == *value)
}
/// The official Python SDK sends a plain return as text and as
/// `{"result":value}`. Emptiness and the boundaries of multi-line items show
/// only in the structure, so that keeps them.
fn restates_wrapped(structured: &Value, parts: &[String]) -> bool {
    let Some(value) = structured
        .as_object()
        .filter(|fields| fields.len() == 1)
        .and_then(|fields| fields.get("result"))
    else {
        return false;
    };
    let text = parts.join("\n");
    !text.trim().is_empty()
        && (restates(value, &text)
            || value.as_array().is_some_and(|items| {
                items.len() == parts.len()
                    && items.iter().zip(parts).all(|(item, part)| {
                        restates(item, part) && !item.as_str().is_some_and(|s| s.contains('\n'))
                    })
            }))
}
/// What the model reads of an item that is not plain text: the text of an
/// embedded resource, as GitHub's server sends a file, or what was left out.
fn other_content(item: &Value) -> String {
    let field = |value: &Value, name: &str| value[name].as_str().unwrap_or("unknown").to_owned();
    let resource = &item["resource"];
    match item["type"].as_str() {
        Some("resource") if resource["text"].is_string() => {
            format!(
                "[resource {}]\n{}",
                field(resource, "uri"),
                field(resource, "text")
            )
        }
        Some("resource") => format!(
            "[resource {} is binary ({}) and was left out]",
            field(resource, "uri"),
            field(resource, "mimeType")
        ),
        Some("resource_link") => format!(
            "[link to resource {}: {}, not fetched]",
            field(item, "name"),
            field(item, "uri")
        ),
        Some(kind @ ("image" | "audio")) => {
            format!("[{kind} ({}) was left out]", field(item, "mimeType"))
        }
        _ => "[unsupported MCP content was left out]".into(),
    }
}
fn project_result(value: &Value) -> Result<ToolResult> {
    let failed = value["isError"] == true;
    let structured = value.get("structuredContent").filter(|s| !s.is_null());
    let content = value.get("content").and_then(Value::as_array);
    if content.is_none() && structured.is_none() {
        return Err(err("MCP returned an empty result"));
    }
    let mut parts = Vec::new();
    let mut images = Vec::new();
    let mut repeated = false;
    for item in content.into_iter().flatten() {
        if let Some(image) = image(item) {
            if images.len() < MAX_IMAGES {
                images.push(image);
                parts.push(format!("[image {}]", images.len()));
            } else {
                parts.push(format!("[image left out: a result shows {MAX_IMAGES}]"));
            }
            continue;
        }
        if item.get("type").and_then(Value::as_str) == Some("text") {
            let text = item
                .get("text")
                .and_then(Value::as_str)
                .ok_or_else(|| err("MCP text content omitted text"))?;
            // the spec asks a server to repeat the structure as text, in any format.
            repeated |= structured
                .is_some_and(|s| serde_json::from_str::<Value>(text).is_ok_and(|t| t == *s));
            parts.push(text.to_string());
        } else {
            parts.push(other_content(item));
        }
    }
    repeated |= structured.is_some_and(|s| restates_wrapped(s, &parts));
    // the model has only the text, so it holds the structure exactly once.
    if let Some(structured) = structured.filter(|_| !repeated) {
        parts.push(serde_json::to_string(structured)?);
    }
    Ok(ToolResult {
        text: if failed {
            format!("MCP tool returned an error:\n{}", parts.join("\n"))
        } else {
            parts.join("\n")
        },
        failed,
        data: structured.cloned(),
        images,
    })
}
/// The most images one result shows, as many as a request to a model does.
const MAX_IMAGES: usize = 8;
/// The image in a content item: an `image`, or an embedded resource that is one.
fn image(item: &Value) -> Option<Vec<u8>> {
    let data = match item["type"].as_str()? {
        "image" => &item["data"],
        "resource" => &item["resource"]["blob"],
        _ => return None,
    };
    let bytes = STANDARD.decode(data.as_str()?.trim()).ok()?;
    [&b"\x89PNG\r\n\x1a\n"[..], b"\xff\xd8\xff", b"GIF8"]
        .iter()
        .any(|start| bytes.starts_with(start))
        .then_some(bytes)
}
pub fn tool_name(server: &str, remote: &str) -> String {
    let prefix = format!("mcp__{server}__");
    let room = 64usize.saturating_sub(prefix.len());
    if !remote.is_empty()
        && remote.len() <= room
        && remote
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        return format!("{prefix}{remote}");
    }
    let hash = crate::digest(remote.as_bytes());
    let suffix = format!("_{}", &hash[..8]);
    let clean = remote
        .bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() || b == b'_' || b == b'-' {
                char::from(b)
            } else {
                '_'
            }
        })
        .take(room.saturating_sub(suffix.len()))
        .collect::<String>();
    format!("{prefix}{clean}{suffix}")
}
fn tokens(text: &str) -> Vec<String> {
    let chars = text.chars().collect::<Vec<_>>();
    let mut words = Vec::new();
    let mut word = String::new();
    for (index, ch) in chars.iter().enumerate() {
        if !ch.is_alphanumeric() {
            if !word.is_empty() {
                words.push(std::mem::take(&mut word));
            }
            continue;
        }
        if !word.is_empty()
            && ch.is_uppercase()
            && (index > 0 && chars[index - 1].is_lowercase()
                || chars.get(index + 1).is_some_and(|c| c.is_lowercase()))
        {
            words.push(std::mem::take(&mut word));
        }
        word.extend(ch.to_lowercase());
    }
    if !word.is_empty() {
        words.push(word);
    }
    words
}
#[expect(
    clippy::cast_precision_loss,
    reason = "catalog and schema size limits bound every count below 2^53"
)]
fn rank_matches(documents: Vec<(Match, Value)>, query: &str) -> (Vec<Match>, usize) {
    let query = query.trim();
    let words = tokens(query);
    let docs = documents
        .into_iter()
        .map(|(item, schema)| {
            let mut terms = tokens(&format!(
                "{} {} {}",
                item.server, item.remote_name, item.description
            ));
            if let Some(properties) = schema.get("properties").and_then(Value::as_object) {
                for property in properties.keys() {
                    terms.extend(tokens(property));
                }
            }
            (item, terms)
        })
        .collect::<Vec<_>>();
    if docs.is_empty() {
        return (Vec::new(), 0);
    }
    let average =
        docs.iter().map(|(_, terms)| terms.len()).sum::<usize>() as f64 / docs.len() as f64;
    let weights: Vec<_> = words
        .iter()
        .filter_map(|word| {
            let df = docs
                .iter()
                .filter(|(_, terms)| terms.contains(word))
                .count();
            if df == 0 {
                return None;
            }
            let df = df as f64;
            let idf = (1.0 + (docs.len() as f64 - df + 0.5) / (df + 0.5)).ln();
            Some((word, idf))
        })
        .collect();
    let mut ranked = docs
        .into_iter()
        .filter_map(|(item, terms)| {
            let exact = item.remote_name.eq_ignore_ascii_case(query);
            let mut score = 0.0;
            for &(word, idf) in &weights {
                let tf = terms.iter().filter(|s| *s == word).count() as f64;
                if tf == 0.0 {
                    continue;
                }
                score += idf * tf * 2.2 / (tf + 1.2 * (0.25 + 0.75 * terms.len() as f64 / average));
            }
            if query.is_empty() || exact || score > 0.0 {
                Some((item, exact, score))
            } else {
                None
            }
        })
        .collect::<Vec<_>>();
    ranked.sort_by(|a, b| {
        b.1.cmp(&a.1)
            .then_with(|| b.2.total_cmp(&a.2))
            .then_with(|| a.0.server.cmp(&b.0.server))
            .then_with(|| a.0.remote_name.cmp(&b.0.remote_name))
    });
    let total = ranked.len();
    let mut size = 2;
    let kept = ranked
        .into_iter()
        .filter_map(|(item, _, _)| {
            let n = serde_json::to_vec(&item).ok()?.len() + 1;
            if size + n > 16 << 10 {
                None
            } else {
                size += n;
                Some(item)
            }
        })
        .collect::<Vec<_>>();
    let omitted = total - kept.len();
    (kept, omitted)
}

fn argument_type(schema: &Value) -> Option<&str> {
    if [
        "$ref",
        "$dynamicRef",
        "$recursiveRef",
        "oneOf",
        "anyOf",
        "allOf",
        "nullable",
    ]
    .iter()
    .any(|key| schema.get(key).is_some())
    {
        return None;
    }
    schema["type"].as_str().filter(|kind| {
        matches!(
            *kind,
            "string" | "boolean" | "number" | "integer" | "object" | "array" | "null"
        )
    })
}

fn check_arguments(tool: &ToolDefinition, args: &Value) -> Result<()> {
    let schema = &tool.parameters;
    // Do not infer constraints from composed schemas or unknown dialect keywords.
    if !schema.as_object().is_some_and(|fields| {
        fields.keys().all(|key| {
            matches!(
                key.as_str(),
                "type"
                    | "required"
                    | "properties"
                    | "additionalProperties"
                    | "patternProperties"
                    | "$schema"
                    | "$id"
                    | "$defs"
                    | "definitions"
                    | "title"
                    | "description"
                    | "$comment"
            )
        })
    }) {
        return Ok(());
    }
    let Some(args) = args.as_object() else {
        return Ok(());
    };
    let properties = schema["properties"].as_object();
    let field = |key: &str| properties.and_then(|p| p.get(key));
    let expected = |key: &str| field(key).and_then(argument_type);
    let expectation =
        |key| expected(key).map_or_else(String::new, |kind| format!("; expects {kind}"));
    let mut problems = Vec::new();
    for key in schema["required"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
    {
        if !args.contains_key(key) {
            problems.push(format!(
                "missing required field {key:?}{}",
                expectation(key)
            ));
        }
    }
    for (key, value) in args {
        let actual = match value {
            Value::String(_) => "string",
            Value::Bool(_) => "boolean",
            Value::Number(n) if n.as_f64().is_some_and(|n| n.fract() == 0.0) => "integer",
            Value::Number(_) => "number",
            Value::Object(_) => "object",
            Value::Array(_) => "array",
            Value::Null => "null",
        };
        if let Some(kind) = expected(key) {
            if kind != actual && !(kind == "number" && actual == "integer") {
                problems.push(format!("field {key:?} expects {kind}, got {actual}"));
            }
        } else if field(key).is_none()
            && schema["additionalProperties"] == false
            && schema.get("patternProperties").is_none()
            && (properties.is_some() || schema.get("properties").is_none())
        {
            let known = properties
                .into_iter()
                .flat_map(|p| p.keys().map(String::as_str));
            let hint = nearest(key, known).map_or_else(String::new, |name| {
                let kind = expected(name).map_or_else(String::new, |kind| format!(" ({kind})"));
                format!("; did you mean {name:?}{kind}?")
            });
            problems.push(format!("unknown field {key:?}{hint}"));
        }
    }
    if problems.is_empty() {
        return Ok(());
    }
    Err(err(format!(
        "Nothing was sent; retry {} with corrected arguments:\n- {}",
        tool.name,
        problems.join("\n- ")
    )))
}

fn check_object(args: &Value) -> Result<()> {
    if !args.is_object() {
        return Err(err(
            "Nothing was sent; retry with arguments as a JSON object",
        ));
    }
    if serde_json::to_vec(args)?.len() > MAX_ARGUMENTS {
        return Err(err(format!(
            "MCP arguments exceed {} KiB",
            MAX_ARGUMENTS >> 10
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests;
