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
mod tests {
    use super::*;
    use std::{
        fs,
        io::{Read, Write},
        net::TcpListener,
        sync::atomic::Ordering,
        thread,
        time::{Duration, Instant},
    };
    fn fixture() -> (tempfile::TempDir, Config) {
        let dir = tempfile::tempdir().unwrap();
        let config = Config {
            profile_dir: dir.path().join("profile"),
            workspace: dir.path().into(),
        };
        (dir, config)
    }
    fn stdio_server(dir: &std::path::Path) -> crate::Server {
        let script = dir.join("server.sh");
        fs::write(&script,r#"
while IFS= read -r line; do
    id=${line#*\"id\":}; id=${id%%,*}
    case "$line" in
        *'"method":"initialize"'*) printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":"2025-03-26","capabilities":{},"serverInfo":{"name":"fixture","version":"1"}}}\n' "$id" ;;
        *'"method":"tools/list"'*) printf '{"jsonrpc":"2.0","id":%s,"result":{"tools":[{"name":"echo","description":"Echo useful text","inputSchema":{"type":"object","properties":{"text":{"type":"string"}}}}]}}\n' "$id" ;;
        *'"method":"tools/call"'*) printf '{"jsonrpc":"2.0","id":%s,"result":{"content":[{"type":"text","text":"observed"}],"isError":false}}\n' "$id" ;;
    esac
done
"#).unwrap();
        crate::Server {
            transport: "stdio".into(),
            command: "/bin/sh".into(),
            args: vec![script.to_string_lossy().into()],
            operation_timeout_ms: Some(1000),
            ..Default::default()
        }
    }
    struct BuiltinFixture;
    impl Builtin for BuiltinFixture {
        fn name(&self) -> &'static str {
            "ev_github"
        }
        fn tools(&self) -> BTreeMap<String, ToolDefinition> {
            BTreeMap::from([(
                "echo".into(),
                ToolDefinition {
                    name: tool_name(self.name(), "echo"),
                    description: "built-in fixture".into(),
                    parameters: json!({"type":"object"}),
                },
            )])
        }
        fn effect(&self, _: &str, _: &Value) -> Result<Option<String>> {
            Ok(Some("fixture write".into()))
        }
        fn call(&self, _: &str, _: &Value, _: &AtomicBool) -> Result<ToolResult> {
            Ok(ToolResult {
                text: "built-in".into(),
                failed: false,
                data: None,
                images: Vec::new(),
            })
        }
    }

    #[test]
    fn held_builtin_read_does_not_widen_admission() {
        use std::sync::{Arc, Mutex, mpsc};

        struct HeldRead(mpsc::Sender<()>, Mutex<mpsc::Receiver<()>>);
        impl Builtin for HeldRead {
            fn name(&self) -> &'static str {
                "ev_github"
            }
            fn tools(&self) -> BTreeMap<String, ToolDefinition> {
                ["read", "other", "write"]
                    .into_iter()
                    .map(|tool| {
                        (
                            tool.into(),
                            ToolDefinition {
                                name: tool_name(self.name(), tool),
                                description: "built-in fixture".into(),
                                parameters: json!({"type":"object"}),
                            },
                        )
                    })
                    .collect()
            }
            fn independent_read(&self, tool: &str) -> bool {
                tool != "write"
            }
            fn effect(&self, tool: &str, _: &Value) -> Result<Option<String>> {
                Ok((tool == "write").then(|| "fixture write".into()))
            }
            fn call(&self, tool: &str, args: &Value, cancel: &AtomicBool) -> Result<ToolResult> {
                if tool == "read" {
                    self.0.send(()).unwrap();
                    self.1
                        .lock()
                        .unwrap()
                        .recv_timeout(Duration::from_secs(5))
                        .unwrap();
                }
                BuiltinFixture.call(tool, args, cancel)
            }
        }

        let (dir, config) = fixture();
        config.save("local", stdio_server(dir.path())).unwrap();
        let (entered, started) = mpsc::channel();
        let (release, held) = mpsc::channel();
        let mut manager = Manager::new(config, BTreeMap::new());
        manager.set_builtin(Arc::new(HeldRead(entered, Mutex::new(held))));
        let cancel = AtomicBool::new(false);
        let read = manager.select("ev_github", "read", &cancel).unwrap().name;
        let write = manager.select("ev_github", "write", &cancel).unwrap().name;
        let external = manager.select("local", "echo", &cancel).unwrap().name;
        manager.definitions();
        let manager = Mutex::new(manager);
        let args = json!({});
        thread::scope(|scope| {
            let release = release;
            let worker = scope.spawn(|| {
                let run = manager
                    .lock()
                    .unwrap()
                    .builtin_call(&read, &args)
                    .unwrap()
                    .unwrap();
                run(&cancel).unwrap()
            });
            started.recv_timeout(Duration::from_secs(5)).unwrap();
            let mut manager = manager.try_lock().unwrap();
            let other = manager.select("ev_github", "other", &cancel).unwrap().name;
            assert!(
                manager.builtin_call(&other, &args).is_none(),
                "pending read"
            );
            assert!(manager.call(&other, &args, &cancel).is_err());
            assert!(
                manager.builtin_call(&write, &args).is_none(),
                "write escaped the lock"
            );
            assert!(
                manager.builtin_call(&external, &args).is_none(),
                "external call escaped the lock"
            );
            assert_eq!(
                manager.call(&write, &args, &cancel).unwrap().text,
                "built-in"
            );
            assert_eq!(
                manager.call(&external, &args, &cancel).unwrap().text,
                "observed"
            );
            manager.close();
            for name in [&read, &other, &write, &external] {
                assert!(manager.builtin_call(name, &args).is_none());
                assert!(manager.call(name, &args, &cancel).is_err());
            }
            release.send(()).unwrap();
            assert_eq!(worker.join().unwrap().text, "built-in");
        });
    }

    #[test]
    fn builtin_calls_enforce_the_argument_limit() {
        let (_dir, config) = fixture();
        let mut manager = Manager::new(config, BTreeMap::new());
        manager.set_builtin(std::sync::Arc::new(BuiltinFixture));
        let cancel = AtomicBool::new(false);
        manager.select("ev_github", "echo", &cancel).unwrap();
        let name = manager.definitions()[0].name.clone();
        let mut call =
            |bytes: usize| manager.call(&name, &json!({"text": "x".repeat(bytes)}), &cancel);
        assert!(call(1).is_ok());
        assert!(call(MAX_ARGUMENTS).is_err());
    }

    #[test]
    fn builtin_mcp_search_keeps_external_configuration_errors_visible() {
        let (_dir, config) = fixture();
        fs::create_dir(&config.profile_dir).unwrap();
        let profile = config.profile_dir.join("mcp.json");
        fs::write(&profile, "not json").unwrap();
        let mut manager = Manager::new(config, BTreeMap::new());
        manager.set_builtin(std::sync::Arc::new(BuiltinFixture));
        let hits = manager
            .search("ev_github echo", &AtomicBool::new(false))
            .unwrap();
        assert_eq!(hits.len(), 1);
        assert!(manager.configuration_error().is_some());
    }

    #[test]
    fn a_search_of_one_server_leaves_the_others_alone() {
        let (dir, config) = fixture();
        config.save("local", stdio_server(dir.path())).unwrap();
        // accepts at the kernel and never answers.
        let held = TcpListener::bind("127.0.0.1:0").unwrap();
        held.set_nonblocking(true).unwrap();
        let server = crate::Server {
            transport: "http".into(),
            url: format!("http://{}/mcp", held.local_addr().unwrap()),
            ..Default::default()
        };
        config.save("held", server).unwrap();
        let mut manager = Manager::new(config, BTreeMap::new());
        manager.set_builtin(std::sync::Arc::new(BuiltinFixture));
        let off = AtomicBool::new(false);
        for name in ["ev_github", "local"] {
            let hits = manager.search_in("echo", Some(name), &off).unwrap();
            assert_eq!(hits.len(), 1);
            assert_eq!(hits[0].server, name);
        }
        assert!(held.accept().is_err(), "the held server was contacted");
        assert!(manager.search_in("echo", Some("absent"), &off).is_err());
        // a search of every server still asks it; hang up so that ends.
        held.set_nonblocking(false).unwrap();
        let asked = thread::spawn(move || held.accept().is_ok());
        assert_eq!(manager.search("echo", &off).unwrap().len(), 2);
        assert!(asked.join().unwrap());
        manager.close();
    }

    #[test]
    fn servers_start_at_the_same_time() {
        let (dir, config) = fixture();
        let names = ["first", "second", "third"];
        let plain = stdio_server(dir.path());
        // each answers once all three run, which one after another they never do.
        let script = "touch \"$1/$2.up\"; \
            until [ -e \"$1/first.up\" ] && [ -e \"$1/second.up\" ] && [ -e \"$1/third.up\" ]; \
            do sleep 0.02; done; exec /bin/sh \"$3\"";
        for name in names {
            let mut server = plain.clone();
            server.startup_timeout_ms = Some(5000);
            server.args = vec![
                "-c".into(),
                script.into(),
                "sh".into(),
                dir.path().to_string_lossy().into(),
                name.into(),
                plain.args[0].clone(),
            ];
            config.save(name, server).unwrap();
        }
        // one that cannot start costs only itself.
        let mut broken = plain.clone();
        broken.command = "/nonexistent/server".into();
        config.save("broken", broken).unwrap();
        let off = AtomicBool::new(false);
        let mut manager = Manager::new(config, BTreeMap::new());
        let hits = manager.search("echo", &off).unwrap();
        let found: Vec<_> = hits.iter().map(|hit| hit.server.as_str()).collect();
        assert_eq!(found, names);
        let health = manager.probe(&off).unwrap();
        let state: Vec<_> = (health.iter())
            .map(|h| (h.server.as_str(), h.status.as_str(), h.error.is_empty()))
            .collect();
        assert_eq!(state[0], ("broken", "connection failed", false));
        assert!(
            state[1..].iter().all(|s| s.1 == "connected" && s.2),
            "{state:?}"
        );
        manager.close();
    }

    #[test]
    fn builtin_mcp_selection_is_reserved_restorable_and_active_only_after_offer() {
        let (dir, config) = fixture();
        config.save("ev_github", stdio_server(dir.path())).unwrap();
        let cancel = AtomicBool::new(false);
        let mut manager = Manager::new(config.clone(), BTreeMap::new());
        manager.set_builtin(std::sync::Arc::new(BuiltinFixture));
        let hits = manager.search("ev_github echo", &cancel).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].description, "built-in fixture");
        let spec = manager.select("ev_github", "echo", &cancel).unwrap();
        assert!(manager.call(&spec.name, &json!({}), &cancel).is_err());
        assert_eq!(manager.definitions(), vec![spec.clone()]);
        assert_eq!(
            manager.call(&spec.name, &json!({}), &cancel).unwrap().text,
            "built-in"
        );
        manager.pause();
        assert!(manager.call(&spec.name, &json!({}), &cancel).is_err());
        manager.renew();
        assert_eq!(manager.definitions(), vec![spec.clone()]);
        let mut restored = Manager::new(config, BTreeMap::new());
        restored.set_builtin(std::sync::Arc::new(BuiltinFixture));
        let logged = ToolDefinition {
            description: "old built-in description".into(),
            ..spec.clone()
        };
        restored.restore("ev_github", "echo", logged).unwrap();
        assert_eq!(restored.definitions(), vec![spec]);
    }

    #[test]
    fn structured_content_is_data_and_reaches_the_model_once() {
        let doc = json!({"result":{"page":1}});
        let (compact, pretty) = (doc.to_string(), serde_json::to_string_pretty(&doc).unwrap());
        let block = |text: &str| json!({"type":"text","text":text});
        let summed = format!("1 page\n{compact}");
        for (result, text, data) in [
            // the copy the spec recommends, however the server formats it.
            (
                json!({"content":[block(&compact)],"structuredContent":doc}),
                compact.as_str(),
                Some(&doc),
            ),
            (
                json!({"content":[block(&pretty)],"structuredContent":doc}),
                pretty.as_str(),
                Some(&doc),
            ),
            (
                json!({"content":[block("1 page"),block(&compact)],"structuredContent":doc}),
                summed.as_str(),
                Some(&doc),
            ),
            // text that differs does not stand in for the structure.
            (
                json!({"content":[block("1 page")],"structuredContent":doc}),
                summed.as_str(),
                Some(&doc),
            ),
            // structure alone.
            (
                json!({"content":[],"structuredContent":doc}),
                compact.as_str(),
                Some(&doc),
            ),
            (
                json!({"structuredContent":doc}),
                compact.as_str(),
                Some(&doc),
            ),
            // no structure: a program parses the text, as it always did.
            (json!({"content":[block(&compact)]}), compact.as_str(), None),
            (
                json!({"content":[block(&compact)],"structuredContent":null}),
                compact.as_str(),
                None,
            ),
        ] {
            let projected = project_result(&result).unwrap();
            assert_eq!(projected.text, text, "{result}");
            assert_eq!(projected.data.as_ref(), data, "{result}");
        }
        assert!(project_result(&json!({})).is_err());
    }
    #[test]
    fn an_embedded_text_resource_reaches_the_model() {
        let result = json!({"content":[
            {"type":"text","text":"successfully downloaded text file"},
            {"type":"resource","resource":{"uri":"repo://o/r/contents/a.js","mimeType":"text/plain","text":"let a\nlet b"}},
            {"type":"resource","resource":{"uri":"repo://o/r/contents/a.png","mimeType":"image/png","blob":"AAAA"}},
            {"type":"resource_link","uri":"file:///main.rs","name":"main.rs"},
            {"type":"image","data":"AAAA","mimeType":"image/png"},
            {"type":"later"},
        ]});
        assert_eq!(
            project_result(&result).unwrap().text,
            "successfully downloaded text file\n\
             [resource repo://o/r/contents/a.js]\nlet a\nlet b\n\
             [resource repo://o/r/contents/a.png is binary (image/png) and was left out]\n\
             [link to resource main.rs: file:///main.rs, not fetched]\n\
             [image (image/png) was left out]\n\
             [unsupported MCP content was left out]"
        );
        let empty = json!({"content":[{"type":"resource","resource":{"uri":"a:b","text":""}}]});
        assert_eq!(project_result(&empty).unwrap().text, "[resource a:b]\n");
    }
    #[test]
    fn a_wrapped_plain_return_reaches_the_model_once() {
        let pretty = "{\n  \"a\": 1\n}";
        for (value, texts, text) in [
            // what the official Python SDK sends for a plain return.
            (json!("ok hi"), vec!["ok hi"], "ok hi".to_owned()),
            (json!(3), vec!["3"], "3".to_owned()),
            (json!(["a", "b"]), vec!["a", "b"], "a\nb".to_owned()),
            (json!([{"a":1}]), vec![pretty], pretty.to_owned()),
            // item boundaries and emptiness show only in the structure.
            (
                json!(["a\nb", "c"]),
                vec!["a\nb", "c"],
                "a\nb\nc\n{\"result\":[\"a\\nb\",\"c\"]}".to_owned(),
            ),
            (json!([]), vec![], "{\"result\":[]}".to_owned()),
            (json!(""), vec![""], "\n{\"result\":\"\"}".to_owned()),
            // text that differs does not stand in for the structure.
            (json!(4), vec!["3"], "3\n{\"result\":4}".to_owned()),
        ] {
            let blocks: Vec<_> = texts
                .iter()
                .map(|text| json!({"type":"text","text":text}))
                .collect();
            let doc = json!({"result":value});
            let projected =
                project_result(&json!({"content":blocks,"structuredContent":doc})).unwrap();
            assert_eq!(projected.text, text);
            assert_eq!(projected.data, Some(doc));
        }
        let other = json!({"content":[{"type":"text","text":"3"}],"structuredContent":{"result":3,"unit":"s"}});
        assert_ne!(project_result(&other).unwrap().text, "3");
    }
    #[test]
    fn images_come_apart_from_the_text() {
        let gif = "R0lGODlhAQABAAAAACw=";
        let shot = json!({"type":"image","data":gif,"mimeType":"image/gif"});
        let file = json!({"type":"resource","resource":{"uri":"repo://a.gif","blob":gif}});
        let result = json!({"content":[{"type":"text","text":"saved"},shot,file]});
        let result = project_result(&result).unwrap();
        assert_eq!(result.text, "saved\n[image 1]\n[image 2]");
        assert_eq!(result.images.len(), 2);
        assert!(
            result
                .images
                .iter()
                .all(|image| image.starts_with(b"GIF89a"))
        );
        // neither an unknown format nor bad data counts as one.
        for data in ["AAAA", "?", ""] {
            let other = json!({"content":[{"type":"image","data":data}]});
            let other = project_result(&other).unwrap();
            assert!(other.images.is_empty() && !other.text.is_empty());
        }
        let many = project_result(&json!({"content":vec![shot; MAX_IMAGES + 1]})).unwrap();
        assert_eq!(many.images.len(), MAX_IMAGES);
        assert!(many.text.ends_with("[image left out: a result shows 8]"));
    }
    #[test]
    fn stray_stdout_lines_leave_the_server_usable() {
        let (dir, config) = fixture();
        let server = stdio_server(dir.path());
        let script = dir.path().join("server.sh");
        let noisy = fs::read_to_string(&script)
            .unwrap()
            .replace("printf '{", "printf 'WARNING: deprecated flag\\n\\n{");
        fs::write(&script, format!("echo 'Server starting on stdio'\n{noisy}")).unwrap();
        config.save("local", server).unwrap();
        let off = AtomicBool::new(false);
        let mut manager = Manager::new(config, BTreeMap::new());
        assert_eq!(manager.search("echo", &off).unwrap().len(), 1);
        let spec = manager.select("local", "echo", &off).unwrap();
        manager.definitions();
        let result = manager.call(&spec.name, &json!({}), &off).unwrap();
        assert_eq!(result.text, "observed");
    }
    #[test]
    fn a_ping_with_the_id_of_a_call_is_answered_and_is_not_its_reply() {
        let (dir, config) = fixture();
        let server = stdio_server(dir.path());
        let script = dir.path().join("server.sh");
        // the server numbers its own requests, and answers the call only
        // once its ping is answered.
        let pings = fs::read_to_string(&script).unwrap().replace(
            r#"*'"method":"tools/call"'*) "#,
            r#"*'"method":"tools/call"'*) printf '{"jsonrpc":"2.0","id":%s,"method":"ping"}\n' "$id"
            IFS= read -r pong; case "$pong" in *'"result":{}'*) ;; *) exit 1 ;; esac
            "#,
        );
        assert!(pings.contains("ping"));
        fs::write(&script, pings).unwrap();
        config.save("local", server).unwrap();
        let off = AtomicBool::new(false);
        let mut manager = Manager::new(config, BTreeMap::new());
        let spec = manager.select("local", "echo", &off).unwrap();
        manager.definitions();
        let result = manager.call(&spec.name, &json!({}), &off).unwrap();
        assert_eq!(result.text, "observed");
    }
    #[test]
    fn stdio_selection_is_promoted_only_for_next_request_and_revalidated_before_effect() {
        let (dir, config) = fixture();
        let server = stdio_server(dir.path());
        config.save("local", server.clone()).unwrap();
        let cancel = AtomicBool::new(false);
        let mut manager = Manager::new(config.clone(), BTreeMap::new());
        assert!(manager.health().is_empty());
        let found = manager.search("echo", &cancel).unwrap();
        assert_eq!(found.len(), 1);
        let spec = manager.select("local", "echo", &cancel).unwrap();
        assert!(manager.lookup(&spec.name).is_none());
        assert!(manager.call(&spec.name, &json!({}), &cancel).is_err());
        assert_eq!(manager.definitions().len(), 1);
        assert_eq!(manager.lookup(&spec.name), Some(("local", "echo")));
        assert_eq!(
            manager
                .call(&spec.name, &json!({"text":"hi"}), &cancel)
                .unwrap()
                .text,
            "observed"
        );
        let mut changed = server;
        changed.env.insert("CHANGED".into(), "1".into());
        config.save("local", changed).unwrap();
        let error = manager.call(&spec.name, &json!({}), &cancel).unwrap_err();
        assert!(error.to_string().contains("next turn"), "{error}");
        manager.close();
        assert!(manager.lookup(&spec.name).is_none());
    }
    #[test]
    fn a_failed_connection_is_tried_again_next_turn_as_its_error_says() {
        let (dir, config) = fixture();
        let server = stdio_server(dir.path());
        let script = dir.path().join("server.sh");
        let working = fs::read_to_string(&script).unwrap();
        fs::write(&script, "exit 3\n").unwrap();
        config.save("local", server).unwrap();
        let off = AtomicBool::new(false);
        let mut manager = Manager::new(config, BTreeMap::new());
        let first = manager.select("local", "echo", &off).unwrap_err();
        assert!(first.to_string().contains("next turn"), "{first}");
        fs::write(&script, working).unwrap();
        // one attempt each turn, so a selection now cannot help.
        assert_eq!(manager.select("local", "echo", &off).unwrap_err(), first);
        manager.renew();
        manager.select("local", "echo", &off).unwrap();
    }
    #[test]
    fn a_server_that_exits_at_startup_says_where_its_stderr_went() {
        let (dir, config) = fixture();
        let server = stdio_server(dir.path());
        let script = dir.path().join("server.sh");
        let seen = dir.path().join("fd2");
        fs::write(
            &script,
            format!(
                "[ -e /proc/self/fd/2 ] && readlink /proc/self/fd/2 > '{}'\necho 'fatal: API_KEY is not set' >&2\nexit 3\n",
                seen.display()
            ),
        )
        .unwrap();
        config.save("local", server).unwrap();
        let mut manager = Manager::new(config, BTreeMap::new());
        let error = manager
            .select("local", "echo", &AtomicBool::new(false))
            .unwrap_err()
            .to_string();
        // the reason stays with the server's log, out of what the model reads.
        assert!(error.contains("server.log"), "{error}");
        assert!(!error.contains("API_KEY"), "{error}");
        if cfg!(target_os = "linux") {
            let fd2 = fs::read_to_string(&seen).unwrap();
            assert_ne!(fd2.trim(), "/dev/null", "stderr was discarded");
        }
    }
    #[test]
    fn a_server_that_died_between_calls_is_started_again_once_a_turn() {
        let (dir, config) = fixture();
        let server = stdio_server(dir.path());
        let script = dir.path().join("server.sh");
        // the server exits right after answering a call.
        let dying = fs::read_to_string(&script).unwrap().replace(
            r#""isError":false}}\n' "$id" ;;"#,
            r#""isError":false}}\n' "$id"; exit 0 ;;"#,
        );
        assert!(dying.contains("exit 0"));
        fs::write(&script, dying).unwrap();
        config.save("local", server).unwrap();
        let off = AtomicBool::new(false);
        let mut manager = Manager::new(config, BTreeMap::new());
        let spec = manager.select("local", "echo", &off).unwrap();
        manager.definitions();
        let wait_for_exit = || thread::sleep(Duration::from_millis(500));
        assert_eq!(
            manager.call(&spec.name, &json!({}), &off).unwrap().text,
            "observed"
        );
        wait_for_exit();
        assert_eq!(
            manager.call(&spec.name, &json!({}), &off).unwrap().text,
            "observed"
        );
        wait_for_exit();
        // one restart a turn, so a server that keeps dying is not respawned per call.
        let error = manager.call(&spec.name, &json!({}), &off).unwrap_err();
        assert!(error.to_string().contains("closed"), "{error}");
    }
    /// The stdio fixture, noting each start's pid in `pids` and each
    /// listing in `lists`.
    fn counted_server(dir: &std::path::Path) -> crate::Server {
        let server = stdio_server(dir);
        let script = dir.join("server.sh");
        let body = fs::read_to_string(&script).unwrap().replace(
            "*'\"method\":\"tools/list\"'*) printf",
            &format!(
                "*'\"method\":\"tools/list\"'*) echo >> '{}'; printf",
                dir.join("lists").display()
            ),
        );
        assert!(body.contains("lists"));
        let pids = dir.join("pids");
        fs::write(&script, format!("echo $$ >> '{}'\n{body}", pids.display())).unwrap();
        server
    }
    fn lines(path: &std::path::Path) -> Vec<String> {
        fs::read_to_string(path)
            .unwrap_or_default()
            .lines()
            .map(String::from)
            .collect()
    }
    fn alive(pid: &str) -> bool {
        let pid = nix::unistd::Pid::from_raw(pid.parse().unwrap());
        nix::sys::signal::kill(pid, None).is_ok()
    }
    /// A pool of the test's own, so expiring it touches no other test.
    fn own_pool() -> &'static Pool {
        Box::leak(Box::new(Pool::new()))
    }
    #[test]
    fn a_server_started_in_one_turn_serves_the_next_unlisted() {
        let (dir, config) = fixture();
        config.save("local", counted_server(dir.path())).unwrap();
        let off = AtomicBool::new(false);
        let mut manager = Manager::with_pool(config, BTreeMap::new(), own_pool());
        let spec = manager.select("local", "echo", &off).unwrap();
        manager.definitions();
        for _ in 0..2 {
            assert_eq!(
                manager.call(&spec.name, &json!({}), &off).unwrap().text,
                "observed"
            );
        }
        let start = Instant::now();
        manager.pause();
        assert!(start.elapsed() < Duration::from_millis(20));
        let pids = lines(&dir.path().join("pids"));
        assert_eq!(pids.len(), 1);
        assert!(alive(&pids[0]), "the turn's end stopped the server");
        manager.renew();
        assert_eq!(
            manager.call(&spec.name, &json!({}), &off).unwrap().text,
            "observed"
        );
        assert_eq!(lines(&dir.path().join("pids")), pids);
        // the selection listed it; the calls reused that list.
        assert_eq!(lines(&dir.path().join("lists")).len(), 1);
        manager.close();
        assert!(!alive(&pids[0]));
    }
    /// The counted fixture, skipping the listing numbers in the shell pattern.
    fn hanging_server(dir: &std::path::Path, hangs: &str) -> crate::Server {
        let mut server = counted_server(dir);
        server.operation_timeout_ms = Some(300);
        let script = dir.join("server.sh");
        let body = fs::read_to_string(&script).unwrap();
        let lists = dir.join("lists").display().to_string();
        let hung = body.replace(
            &format!("echo >> '{lists}'; printf"),
            &format!("echo >> '{lists}'; n=$(wc -l < '{lists}'); case $((n)) in {hangs}) continue;; esac; printf"),
        );
        assert_ne!(hung, body);
        fs::write(&script, hung).unwrap();
        server
    }
    #[test]
    fn a_server_that_hangs_on_its_listing_is_started_again() {
        let (dir, config) = fixture();
        config
            .save("local", hanging_server(dir.path(), "1|2"))
            .unwrap();
        let off = AtomicBool::new(false);
        let mut manager = Manager::with_pool(config, BTreeMap::new(), own_pool());
        let pids = || lines(&dir.path().join("pids"));
        // it may only be slow, so the next turn asks the same process.
        assert!(manager.search("echo", &off).unwrap().is_empty());
        manager.renew();
        let error = manager.select("local", "echo", &off).unwrap_err();
        assert!(error.to_string().contains("starts it again"), "{error}");
        assert_eq!(pids().len(), 1);
        // the rest of the turn does not wait for it.
        assert!(manager.search("echo", &off).unwrap().is_empty());
        assert_eq!(lines(&dir.path().join("lists")).len(), 2);
        assert_eq!(manager.health()[0].status, "connection failed");
        manager.renew();
        assert_eq!(manager.search("echo", &off).unwrap().len(), 1);
        assert_eq!(pids().len(), 2);
        manager.close();
    }
    #[test]
    fn a_server_that_lists_on_the_second_try_is_kept() {
        let (dir, config) = fixture();
        config
            .save("local", hanging_server(dir.path(), "1|3"))
            .unwrap();
        let off = AtomicBool::new(false);
        let mut manager = Manager::with_pool(config, BTreeMap::new(), own_pool());
        for _ in 0..2 {
            assert!(manager.search("echo", &off).unwrap().is_empty());
            assert_eq!(manager.search("echo", &off).unwrap().len(), 1);
            // the next refresh gets its own second try.
            manager.peers.get_mut("local").unwrap().tools = None;
            manager.renew();
        }
        assert_eq!(lines(&dir.path().join("lists")).len(), 4);
        assert_eq!(lines(&dir.path().join("pids")).len(), 1);
        manager.close();
    }
    #[test]
    fn a_call_that_rechecks_a_stale_selection_also_retires_a_hung_server() {
        let (dir, config) = fixture();
        config
            .save("local", hanging_server(dir.path(), "2|3"))
            .unwrap();
        let off = AtomicBool::new(false);
        let mut manager = Manager::with_pool(config, BTreeMap::new(), own_pool());
        let mut old = manager.select("local", "echo", &off).unwrap();
        let name = old.name.clone();
        old.description.push_str(" (old)");
        manager.restore("local", "echo", old).unwrap();
        manager.definitions();
        for _ in 0..2 {
            manager.renew();
            let error = manager.call(&name, &json!({}), &off).unwrap_err();
            assert!(error.to_string().contains("call was not sent"), "{error}");
        }
        assert_eq!(manager.health()[0].status, "connection failed");
        manager.renew();
        assert_eq!(manager.search("echo", &off).unwrap().len(), 1);
        assert_eq!(lines(&dir.path().join("pids")).len(), 2);
    }
    #[test]
    fn cancelling_a_listing_is_not_a_second_server_failure() {
        let (dir, config) = fixture();
        config
            .save("local", hanging_server(dir.path(), "1|2"))
            .unwrap();
        let cancel = AtomicBool::new(false);
        let mut manager = Manager::with_pool(config, BTreeMap::new(), own_pool());
        assert!(manager.search("echo", &cancel).unwrap().is_empty());
        let lists = dir.path().join("lists");
        let error = thread::scope(|scope| {
            scope.spawn(|| {
                let until = Instant::now() + Duration::from_secs(3);
                while lines(&lists).len() < 2 {
                    assert!(Instant::now() < until, "no second listing");
                    thread::sleep(Duration::from_millis(5));
                }
                cancel.store(true, Ordering::Release);
            });
            manager.select("local", "echo", &cancel).unwrap_err()
        });
        assert!(matches!(error, crate::Error::Cancelled(_)), "{error}");
        cancel.store(false, Ordering::Release);
        manager.renew();
        assert_eq!(manager.search("echo", &cancel).unwrap().len(), 1);
        assert_eq!(lines(&dir.path().join("pids")).len(), 1);
    }
    #[test]
    fn a_kept_server_stops_once_idle_and_starts_again_on_next_use() {
        let (dir, config) = fixture();
        config.save("local", counted_server(dir.path())).unwrap();
        let off = AtomicBool::new(false);
        let pool = own_pool();
        let mut manager = Manager::with_pool(config, BTreeMap::new(), pool);
        let spec = manager.select("local", "echo", &off).unwrap();
        manager.definitions();
        let before = Instant::now();
        manager.pause();
        let ended = Instant::now();
        // the clock is the test's: short of the idle time, then past it.
        assert!(pool.expire(before).is_empty());
        let expired = pool.expire(ended + crate::idle::IDLE);
        assert_eq!(expired.len(), 1);
        drop(expired);
        let pids = lines(&dir.path().join("pids"));
        assert!(!alive(&pids[0]));
        manager.renew();
        assert_eq!(
            manager.call(&spec.name, &json!({}), &off).unwrap().text,
            "observed"
        );
        assert_eq!(lines(&dir.path().join("pids")).len(), 2);
        manager.close();
    }
    #[test]
    fn past_the_cap_the_server_idle_longest_stops_first() {
        let (dir, config) = fixture();
        let server = stdio_server(dir.path());
        for index in 0..crate::idle::MAX_IDLE {
            config.save(&format!("s{index}"), server.clone()).unwrap();
        }
        let (other_dir, other) = fixture();
        other.save("late", stdio_server(other_dir.path())).unwrap();
        let off = AtomicBool::new(false);
        let pool = own_pool();
        let mut full = Manager::with_pool(config, BTreeMap::new(), pool);
        let mut late = Manager::with_pool(other, BTreeMap::new(), pool);
        assert_eq!(
            full.search("echo", &off).unwrap().len(),
            crate::idle::MAX_IDLE
        );
        full.pause();
        late.search("echo", &off).unwrap();
        late.pause();
        // the turn parked s0 first.
        assert!(pool.take(full.id, "s0").is_none(), "s0 was kept");
        for index in 1..crate::idle::MAX_IDLE {
            assert!(pool.take(full.id, &format!("s{index}")).is_some());
        }
        assert!(pool.take(late.id, "late").is_some());
    }
    #[test]
    fn a_kept_server_that_died_while_idle_starts_again_on_next_use() {
        let (dir, config) = fixture();
        config.save("local", counted_server(dir.path())).unwrap();
        let off = AtomicBool::new(false);
        let mut manager = Manager::with_pool(config, BTreeMap::new(), own_pool());
        let spec = manager.select("local", "echo", &off).unwrap();
        manager.definitions();
        manager.pause();
        let pids = lines(&dir.path().join("pids"));
        let pid = nix::unistd::Pid::from_raw(pids[0].parse().unwrap());
        nix::sys::signal::kill(pid, nix::sys::signal::Signal::SIGKILL).unwrap();
        thread::sleep(Duration::from_millis(100));
        manager.renew();
        assert_eq!(
            manager.call(&spec.name, &json!({}), &off).unwrap().text,
            "observed"
        );
        assert_eq!(lines(&dir.path().join("pids")).len(), 2);
        manager.close();
    }
    #[test]
    fn a_server_whose_output_ended_under_a_live_wrapper_starts_again() {
        let (dir, config) = fixture();
        let server = counted_server(dir.path());
        let script = dir.path().join("server.sh");
        // the wrapper outlives the first server it ran, which dies after a call.
        let body = fs::read_to_string(&script).unwrap().replace(
            "\"isError\":false}}\\n' \"$id\" ;;",
            "\"isError\":false}}\\n' \"$id\"; [ -e died ] || { touch died; exec >&-; exec sleep 60; } ;;",
        );
        assert!(body.contains("touch died"));
        fs::write(&script, body).unwrap();
        config.save("local", server).unwrap();
        let off = AtomicBool::new(false);
        let mut manager = Manager::with_pool(config, BTreeMap::new(), own_pool());
        let spec = manager.select("local", "echo", &off).unwrap();
        manager.definitions();
        manager.call(&spec.name, &json!({}), &off).unwrap();
        let old = lines(&dir.path().join("pids")).remove(0);
        let connection = manager
            .peers
            .get_mut("local")
            .unwrap()
            .connection
            .as_mut()
            .unwrap();
        let until = Instant::now() + Duration::from_secs(5);
        while !connection.exited() {
            assert!(Instant::now() < until, "the reader did not finish");
            thread::sleep(Duration::from_millis(5));
        }
        assert!(alive(&old), "the wrapper must still be running");
        let mut turns = Vec::new();
        for _ in 0..2 {
            manager.renew();
            turns.push(manager.call(&spec.name, &json!({}), &off).map(|r| r.text));
        }
        assert_eq!(turns, [Ok("observed".into()), Ok("observed".into())]);
        assert_eq!(lines(&dir.path().join("pids")).len(), 2);
        manager.close();
        assert!(!alive(&old));
    }
    #[test]
    fn losing_stdout_during_a_call_does_not_replay_it() {
        let (dir, config) = fixture();
        let server = counted_server(dir.path());
        let script = dir.path().join("server.sh");
        let body = fs::read_to_string(&script).unwrap().replace(
            r#"'"method":"tools/call"'*) printf"#,
            r#"'"method":"tools/call"'*) echo "$line" >> calls; exec >&-; exec sleep 60; printf"#,
        );
        assert!(body.contains(">> calls"));
        fs::write(script, body).unwrap();
        config.save("local", server).unwrap();
        let off = AtomicBool::new(false);
        let mut manager = Manager::with_pool(config, BTreeMap::new(), own_pool());
        let spec = manager.select("local", "echo", &off).unwrap();
        manager.definitions();
        let error = manager.call(&spec.name, &json!({}), &off).unwrap_err();
        assert!(
            error.to_string().contains("may have taken effect"),
            "{error}"
        );
        let later = manager.call(&spec.name, &json!({}), &off).unwrap_err();
        assert!(later.to_string().contains("earlier"), "{later}");
        manager.close();
        let pids = lines(&dir.path().join("pids"));
        assert_eq!(pids.len(), 1);
        assert!(!alive(&pids[0]));
        assert_eq!(lines(&dir.path().join("calls")).len(), 1);
    }
    #[test]
    fn a_changed_definition_retires_the_kept_server_without_waiting() {
        let (dir, config) = fixture();
        let server = counted_server(dir.path());
        let script = dir.path().join("server.sh");
        // a server that ignores the polite signal takes the whole grace period.
        let body = fs::read_to_string(&script).unwrap();
        fs::write(&script, format!("trap '' TERM\n{body}")).unwrap();
        config.save("local", server.clone()).unwrap();
        let off = AtomicBool::new(false);
        let mut manager = Manager::with_pool(config.clone(), BTreeMap::new(), own_pool());
        manager.select("local", "echo", &off).unwrap();
        manager.pause();
        let old = lines(&dir.path().join("pids")).remove(0);
        let mut changed = server;
        changed.env.insert("CHANGED".into(), "1".into());
        config.save("local", changed).unwrap();
        manager.renew();
        assert!(manager.available());
        // the next turn did not wait for the old server to exit.
        assert!(alive(&old));
        manager.select("local", "echo", &off).unwrap();
        assert_eq!(lines(&dir.path().join("pids")).len(), 2);
        let until = Instant::now() + Duration::from_secs(5);
        while alive(&old) {
            assert!(Instant::now() < until, "the old server was not stopped");
            thread::sleep(Duration::from_millis(5));
        }
        manager.close();
    }
    #[test]
    fn a_failed_listing_after_a_change_does_not_leave_the_old_list() {
        let (dir, config) = fixture();
        let server = counted_server(dir.path());
        let script = dir.path().join("server.sh");
        // at its first call the tool changes, and the first listing after
        // that gets no reply.
        let body = fs::read_to_string(&script).unwrap()
            .replace(
                "*'\"method\":\"tools/call\"'*) printf",
                r#"*'"method":"tools/call"'*) printf '{"jsonrpc":"2.0","method":"notifications/tools/list_changed"}\n'; changed=1; printf"#,
            )
            .replace(
                "*'\"method\":\"tools/list\"'*) echo >> ",
                "*'\"method\":\"tools/list\"'*) if [ -n \"$changed\" ] && [ -z \"$hung\" ]; then hung=1; echo >> lists.hung; continue; fi; echo >> ",
            )
            .replace("Echo useful text", r#"Echo '"${changed:+changed }"'text"#);
        assert!(body.contains("hung=1"));
        fs::write(&script, body).unwrap();
        config.save("local", server).unwrap();
        let off = AtomicBool::new(false);
        let mut manager = Manager::with_pool(config, BTreeMap::new(), own_pool());
        let spec = manager.select("local", "echo", &off).unwrap();
        manager.definitions();
        // the server said its list changed before this reply.
        manager.call(&spec.name, &json!({}), &off).unwrap();
        let error = manager.call(&spec.name, &json!({}), &off).unwrap_err();
        assert!(error.to_string().contains("timed out"), "{error}");
        // the list the server said changed is not trusted for the next call.
        let error = manager.call(&spec.name, &json!({}), &off).unwrap_err();
        assert!(error.to_string().contains("schema changed"), "{error}");
        manager.close();
    }
    #[test]
    fn close_waits_for_a_server_the_pool_is_still_stopping() {
        let (dir, config) = fixture();
        let server = counted_server(dir.path());
        let script = dir.path().join("server.sh");
        // it takes the whole grace period, and then SIGKILL.
        let body = fs::read_to_string(&script).unwrap();
        fs::write(&script, format!("trap '' TERM\n{body}")).unwrap();
        config.save("local", server.clone()).unwrap();
        let off = AtomicBool::new(false);
        let mut manager = Manager::with_pool(config.clone(), BTreeMap::new(), own_pool());
        manager.select("local", "echo", &off).unwrap();
        manager.pause();
        let old = lines(&dir.path().join("pids")).remove(0);
        let mut changed = server;
        changed.env.insert("CHANGED".into(), "1".into());
        config.save("local", changed).unwrap();
        manager.renew();
        // the changed server goes to the pool's thread to stop.
        assert!(manager.available());
        manager.close();
        assert!(!alive(&old), "close returned before its server stopped");
    }
    #[test]
    fn a_turn_that_uses_no_mcp_leaves_kept_servers_to_expire() {
        let (dir, config) = fixture();
        config.save("local", counted_server(dir.path())).unwrap();
        let off = AtomicBool::new(false);
        let pool = own_pool();
        let mut manager = Manager::with_pool(config, BTreeMap::new(), pool);
        let spec = manager.select("local", "echo", &off).unwrap();
        manager.definitions();
        manager.pause();
        let ended = Instant::now();
        // the next turn builds its model requests and calls nothing.
        manager.renew();
        assert!(manager.available());
        assert_eq!(manager.definitions().len(), 1);
        // while that turn runs, the server's idle time passes.
        let expired = pool.expire(ended + crate::idle::IDLE);
        assert_eq!(expired.len(), 1, "a turn that used no MCP kept the server");
        drop(expired);
        manager.pause();
        manager.renew();
        assert_eq!(
            manager.call(&spec.name, &json!({}), &off).unwrap().text,
            "observed"
        );
        assert_eq!(lines(&dir.path().join("pids")).len(), 2);
        manager.close();
    }
    #[test]
    fn a_cached_list_is_listed_again_when_the_server_says_it_changed() {
        let (dir, config) = fixture();
        let server = counted_server(dir.path());
        let script = dir.path().join("server.sh");
        // at its first call, the server changes the tool and says so.
        let body = fs::read_to_string(&script).unwrap()
            .replace(
                "*'\"method\":\"tools/call\"'*) printf",
                r#"*'"method":"tools/call"'*) printf '{"jsonrpc":"2.0","method":"notifications/tools/list_changed"}\n'; changed=1; printf"#,
            )
            .replace("Echo useful text", r#"Echo '"${changed:+changed }"'text"#);
        assert!(body.contains("changed=1"));
        fs::write(&script, body).unwrap();
        config.save("local", server).unwrap();
        let off = AtomicBool::new(false);
        let mut manager = Manager::with_pool(config, BTreeMap::new(), own_pool());
        let spec = manager.select("local", "echo", &off).unwrap();
        manager.definitions();
        // the server said its list changed before this reply.
        manager.call(&spec.name, &json!({}), &off).unwrap();
        assert_eq!(lines(&dir.path().join("lists")).len(), 1);
        let error = manager.call(&spec.name, &json!({}), &off).unwrap_err();
        assert!(error.to_string().contains("schema changed"), "{error}");
        assert_eq!(lines(&dir.path().join("lists")).len(), 2);
        let spec = manager.select("local", "echo", &off).unwrap();
        assert_eq!(spec.description, "Echo changed text");
        manager.close();
    }
    #[test]
    fn an_expired_http_session_is_initialized_again_for_the_listing() {
        // the last two are the SDK example's answer to an unknown session,
        // without and with the request's ID.
        for (status, id) in [
            ("404 Not Found", None),
            ("400 Bad Request", Some(false)),
            ("400 Bad Request", Some(true)),
        ] {
            expired_session_is_replaced(status, id);
        }
    }
    fn expired_session_is_replaced(status: &'static str, id: Option<bool>) {
        let (_dir, config) = fixture();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let log = seen.clone();
        thread::spawn(move || {
            let (mut sessions, mut listed_s1) = (0, 0);
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let (value, session) = request_in_session(&mut stream);
                let method = value["method"].as_str().unwrap_or_default().to_owned();
                log.lock().unwrap().push(format!("{method} {session}"));
                let reply = |result: Value, session: &str| {
                    let body =
                        json!({"jsonrpc":"2.0","id":value["id"],"result":result}).to_string();
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nMcp-Session-Id: {session}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    )
                };
                let answer = match method.as_str() {
                    "initialize" => {
                        sessions += 1;
                        reply(
                            json!({"protocolVersion":"2025-03-26","capabilities":{}}),
                            &format!("s{sessions}"),
                        )
                    }
                    "notifications/initialized" => {
                        "HTTP/1.1 202 Accepted\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                            .into()
                    }
                    "tools/list" if session == "s1" && listed_s1 > 0 => {
                        let body = id.map_or(String::new(), |same| {
                            let id = if same { value["id"].clone() } else { Value::Null };
                            json!({"jsonrpc":"2.0","id":id,"error":{"code":-32000,"message":"Bad Request: No valid session ID provided"}}).to_string()
                        });
                        format!(
                            "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        )
                    }
                    "tools/list" => {
                        listed_s1 += usize::from(session == "s1");
                        reply(
                            json!({"tools":[{"name":"echo","description":"Echo useful text","inputSchema":{"type":"object"}}]}),
                            &session,
                        )
                    }
                    _ => reply(
                        json!({"content":[{"type":"text","text":"observed"}],"isError":false}),
                        &session,
                    ),
                };
                stream.write_all(answer.as_bytes()).unwrap();
            }
        });
        let (mut manager, name) = selected_http(address, config);
        let off = AtomicBool::new(false);
        assert_eq!(
            manager.call(&name, &json!({}), &off).unwrap().text,
            "observed"
        );
        let seen = seen.lock().unwrap().clone();
        assert_eq!(
            seen.iter()
                .filter(|line| line.starts_with("initialize"))
                .count(),
            2,
            "{seen:?}"
        );
        assert!(seen.contains(&"tools/call s2".to_owned()), "{seen:?}");
        assert_eq!(
            seen.iter()
                .filter(|line| line.starts_with("tools/call"))
                .count(),
            1
        );
    }
    #[test]
    fn selections_keep_their_order_across_turns_while_the_server_is_usable() {
        let (dir, config) = fixture();
        let script = dir.path().join("two.sh");
        fs::write(&script, r#"
while IFS= read -r line; do
    id=${line#*\"id\":}; id=${id%%,*}
    case "$line" in
        *'"method":"initialize"'*) printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":"2025-03-26","capabilities":{}}}\n' "$id" ;;
        *'"method":"tools/list"'*) printf '{"jsonrpc":"2.0","id":%s,"result":{"tools":[{"name":"zulu","description":"Z","inputSchema":{"type":"object"}},{"name":"alpha","description":"A","inputSchema":{"type":"object"}}]}}\n' "$id" ;;
    esac
done
"#).unwrap();
        config
            .save(
                "local",
                crate::Server {
                    transport: "stdio".into(),
                    command: "/bin/sh".into(),
                    args: vec![script.to_string_lossy().into_owned()],
                    ..Default::default()
                },
            )
            .unwrap();
        let off = AtomicBool::new(false);
        let mut manager = Manager::new(config.clone(), BTreeMap::new());
        let names = |manager: &mut Manager| -> Vec<String> {
            manager.definitions().into_iter().map(|d| d.name).collect()
        };
        manager.select("local", "zulu", &off).unwrap();
        assert_eq!(names(&mut manager), ["mcp__local__zulu"]);
        manager.select("local", "alpha", &off).unwrap();
        // a later selection follows the earlier ones, whatever its name.
        assert_eq!(
            names(&mut manager),
            ["mcp__local__zulu", "mcp__local__alpha"]
        );
        manager.pause();
        assert!(manager.lookup("mcp__local__zulu").is_none());
        manager.renew();
        assert!(manager.available());
        assert_eq!(
            names(&mut manager),
            ["mcp__local__zulu", "mcp__local__alpha"]
        );
        manager.pause();
        config.remove("local").unwrap();
        manager.renew();
        assert!(!manager.available());
        assert_eq!(names(&mut manager), Vec::<String>::new());
        manager.close();
    }
    #[test]
    fn a_restored_selection_connects_only_for_its_first_call() {
        let (dir, config) = fixture();
        let server = stdio_server(dir.path());
        let script = dir.path().join("server.sh");
        let body = fs::read_to_string(&script).unwrap();
        let started = dir.path().join("started");
        fs::write(&script, format!("touch {}\n{body}", started.display())).unwrap();
        config.save("local", server).unwrap();
        let off = AtomicBool::new(false);
        let spec = |parameters: Value| ToolDefinition {
            name: "mcp__local__echo".into(),
            description: "Echo useful text".into(),
            parameters,
        };
        let schema = json!({"type":"object","properties":{"text":{"type":"string"}}});
        let mut manager = Manager::new(config, BTreeMap::new());
        manager
            .restore("local", "echo", spec(schema.clone()))
            .unwrap();
        // what the log says only binds a server and tool of that name.
        assert!(manager.restore("gone", "echo", spec(schema)).is_err());
        assert!(
            manager
                .restore("local", "other", spec(json!({"type":"object"})))
                .is_err()
        );
        assert_eq!(manager.definitions().len(), 1);
        assert!(!started.exists(), "restoring must not start a server");
        assert_eq!(
            manager
                .call("mcp__local__echo", &json!({}), &off)
                .unwrap()
                .text,
            "observed"
        );
        assert!(started.exists());
        manager.close();
    }
    #[test]
    fn expanded_schemas_must_fit_the_selection_limit_together() {
        let (dir, config) = fixture();
        config.save("local", stdio_server(dir.path())).unwrap();
        let mut manager = Manager::new(config, BTreeMap::new());
        // the offer retains the definition and copies its properties to the root.
        let tool = |name: &str| ToolDefinition {
            name: tool_name("local", name),
            description: String::new(),
            parameters: json!({"$ref":"#/$defs/input", "$defs":{"input":{"properties":{
                "arg":{"type":"string","description":"x".repeat(50 << 10)}
            }}}}),
        };
        manager.restore("local", "a", tool("a")).unwrap();
        assert_eq!(manager.definitions().len(), 1);
        manager.restore("local", "a", tool("a")).unwrap();
        manager.restore("local", "b", tool("b")).unwrap();
        let error = manager.restore("local", "c", tool("c")).unwrap_err();
        assert!(error.to_string().contains("schema limit"), "{error}");
        let offered = manager.definitions();
        assert_eq!(offered.len(), 2);
        assert!(serde_json::to_vec(&offered).unwrap().len() <= 256 << 10);
    }
    #[test]
    fn a_restored_selection_keeps_the_schema_limit_and_a_stale_schema_is_refused() {
        let (dir, config) = fixture();
        config.save("local", stdio_server(dir.path())).unwrap();
        let off = AtomicBool::new(false);
        let mut manager = Manager::new(config, BTreeMap::new());
        let large = |name: &str| ToolDefinition {
            name: format!("mcp__local__{name}"),
            description: "x".repeat(130 << 10),
            parameters: json!({"type":"object"}),
        };
        manager.restore("local", "first", large("first")).unwrap();
        let error = manager.restore("local", "second", large("second"));
        assert!(error.unwrap_err().to_string().contains("schema limit"));
        assert_eq!(manager.definitions().len(), 1);
        // the server decides at the call: it no longer offers this tool.
        let error = manager
            .call("mcp__local__first", &json!({}), &off)
            .unwrap_err();
        assert!(error.to_string().contains("schema changed"), "{error}");
        manager.close();
    }
    #[test]
    fn catalog_notifications_during_listing_remain_dirty_for_the_next_selection() {
        let (dir, config) = fixture();
        let script = dir.path().join("changed.sh");
        fs::write(&script,r#"
count=0
while IFS= read -r line; do
    id=${line#*\"id\":}; id=${id%%,*}
    case "$line" in
        *'"method":"initialize"'*) printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":"2025-03-26","capabilities":{}}}\n' "$id" ;;
        *'"method":"tools/list"'*)
            count=$((count+1))
            if [ "$count" = 1 ]; then
                printf '{"jsonrpc":"2.0","method":"notifications/tools/list_changed"}\n'
                name=before
            else name=after; fi
            printf '{"jsonrpc":"2.0","id":%s,"result":{"tools":[{"name":"%s","description":"Catalog entry","inputSchema":{"type":"object"}}]}}\n' "$id" "$name" ;;
    esac
done
"#).unwrap();
        config
            .save(
                "local",
                crate::Server {
                    transport: "stdio".into(),
                    command: "/bin/sh".into(),
                    args: vec![script.to_string_lossy().into_owned()],
                    ..Default::default()
                },
            )
            .unwrap();
        let mut manager = Manager::new(config, BTreeMap::new());
        let off = AtomicBool::new(false);
        assert_eq!(
            manager.search("before", &off).unwrap()[0].remote_name,
            "before"
        );
        assert!(manager.select("local", "after", &off).is_ok());
        manager.close();
    }
    #[test]
    fn cancelled_empty_catalog_does_not_load_or_connect() {
        let (_dir, config) = fixture();
        let mut manager = Manager::new(config, BTreeMap::new());
        assert!(manager.search("", &AtomicBool::new(true)).is_err());
        assert!(!manager.loaded);
        assert!(manager.health().is_empty());
    }
    #[test]
    fn untrusted_project_never_starts_process() {
        let (dir, config) = fixture();
        let marker = dir.path().join("effect");
        let server = crate::Server {
            transport: "stdio".into(),
            command: "/bin/sh".into(),
            args: vec!["-c".into(), format!("touch {}", marker.display())],
            ..Default::default()
        };
        fs::write(
            dir.path().join(".mcp.json"),
            serde_json::to_vec(&json!({"servers":{"local":server}})).unwrap(),
        )
        .unwrap();
        let mut manager = Manager::new(config, BTreeMap::new());
        assert!(
            manager
                .search("", &AtomicBool::new(false))
                .unwrap()
                .is_empty()
        );
        assert!(!marker.exists());
    }
    #[test]
    fn cancelled_stdio_read_is_bounded_and_close_reaps_process() {
        let (dir, config) = fixture();
        let mut server = stdio_server(dir.path());
        server.args = vec!["-c".into(), "while :; do sleep 1; done".into()];
        config.save("local", server).unwrap();
        let cancel = std::sync::Arc::new(AtomicBool::new(false));
        let setter = cancel.clone();
        thread::spawn(move || {
            thread::sleep(Duration::from_millis(50));
            setter.store(true, Ordering::Release);
        });
        let start = Instant::now();
        let mut manager = Manager::new(config, BTreeMap::new());
        assert!(manager.search("", &cancel).is_err());
        manager.close();
        assert!(start.elapsed() < Duration::from_secs(2));
    }
    #[test]
    fn close_is_prompt_while_a_detached_grandchild_keeps_stdout_open() {
        let (dir, config) = fixture();
        let mut server = stdio_server(dir.path());
        let script = dir.path().join("server.sh");
        let body = fs::read_to_string(&script).unwrap();
        // the new session escapes the group kill and holds the pipe open.
        fs::write(&script, format!("setsid sleep 3 &\n{body}")).unwrap();
        server.args = vec![script.to_string_lossy().into()];
        config.save("local", server).unwrap();
        let mut manager = Manager::new(config, BTreeMap::new());
        assert_eq!(
            manager
                .search("echo", &AtomicBool::new(false))
                .unwrap()
                .len(),
            1
        );
        let start = Instant::now();
        manager.close();
        assert!(start.elapsed() < Duration::from_secs(1));
    }
    #[test]
    fn close_stops_servers_together_and_reaps_them() {
        let (dir, config) = fixture();
        let server = stdio_server(dir.path());
        let script = dir.path().join("server.sh");
        let body = fs::read_to_string(&script).unwrap();
        let pids = dir.path().join("pids");
        fs::write(&script, format!("echo $$ >> {}\n{body}", pids.display())).unwrap();
        for index in 0..8 {
            config.save(&format!("s{index}"), server.clone()).unwrap();
        }
        let mut manager = Manager::new(config, BTreeMap::new());
        assert_eq!(
            manager
                .search("echo", &AtomicBool::new(false))
                .unwrap()
                .len(),
            8
        );
        // servers kept between turns stop together too.
        manager.pause();
        manager.renew();
        assert!(manager.available());
        manager.pause();
        let start = Instant::now();
        manager.close();
        let elapsed = start.elapsed();
        // one grace period for all, not one each.
        assert!(elapsed < Duration::from_millis(300), "{elapsed:?}");
        let pids = fs::read_to_string(pids).unwrap();
        assert_eq!(pids.lines().count(), 8);
        for pid in pids.lines() {
            let pid = nix::unistd::Pid::from_raw(pid.parse().unwrap());
            assert_eq!(
                nix::sys::signal::kill(pid, None),
                Err(nix::errno::Errno::ESRCH)
            );
        }
    }
    /// A request's body and its `Mcp-Session-Id`, empty when absent.
    fn request_in_session(stream: &mut std::net::TcpStream) -> (Value, String) {
        stream.set_nonblocking(false).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        let mut head = Vec::new();
        let mut byte = [0u8; 1];
        while !head.ends_with(b"\r\n\r\n") {
            stream.read_exact(&mut byte).unwrap();
            head.push(byte[0]);
        }
        let head = String::from_utf8(head).unwrap();
        let header = |name: &str| {
            head.lines().find_map(|line| {
                let (key, value) = line.split_once(':')?;
                key.eq_ignore_ascii_case(name)
                    .then(|| value.trim().to_owned())
            })
        };
        let length = header("content-length").map_or(0, |v| v.parse().unwrap());
        let mut body = vec![0; length];
        stream.read_exact(&mut body).unwrap();
        (
            serde_json::from_slice(&body).unwrap_or(Value::Null),
            header("mcp-session-id").unwrap_or_default(),
        )
    }
    fn request(stream: &mut std::net::TcpStream) -> Value {
        // macOS accepts inherit the listener's nonblocking mode.
        stream.set_nonblocking(false).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        let mut data = Vec::new();
        let mut byte = [0u8; 1];
        while !data.ends_with(b"\r\n\r\n") {
            stream.read_exact(&mut byte).unwrap();
            data.push(byte[0]);
        }
        let text = String::from_utf8(data).unwrap();
        let length = text
            .lines()
            .find_map(|line| {
                line.to_ascii_lowercase()
                    .strip_prefix("content-length:")
                    .and_then(|s| s.trim().parse::<usize>().ok())
            })
            .unwrap_or(0);
        let mut bytes = vec![0; length];
        stream.read_exact(&mut bytes).unwrap();
        // a closing DELETE has no body.
        serde_json::from_slice(&bytes).unwrap_or(Value::Null)
    }
    #[test]
    fn http_streaming_catalog_and_uncertain_call_are_not_retried() {
        let (dir, config) = fixture();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        listener.set_nonblocking(true).unwrap();
        let fixture = thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(5);
            let mut calls = 0;
            let mut steps = 0;
            while Instant::now() < deadline {
                let (mut stream, _) = match listener.accept() {
                    Ok(v) => v,
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        if calls > 0 {
                            thread::sleep(Duration::from_millis(100));
                            break;
                        }
                        thread::sleep(Duration::from_millis(5));
                        continue;
                    }
                    Err(e) => panic!("{e}"),
                };
                let value = request(&mut stream);
                if value.is_null() {
                    continue;
                }
                steps += 1;
                let id = value["id"].clone();
                let method = value["method"].as_str().unwrap();
                if method == "tools/call" {
                    calls += 1;
                    drop(stream);
                    continue;
                }
                if method == "notifications/initialized" {
                    write!(
                        stream,
                        "HTTP/1.1 202 Accepted\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    )
                    .unwrap();
                    continue;
                }
                let result = if method == "initialize" {
                    json!({"protocolVersion":"2025-03-26","capabilities":{},"serverInfo":{"name":"fixture","version":"1"}})
                } else {
                    json!({"tools":[{"name":"echo","description":"Echo","inputSchema":{"type":"object"}}]})
                };
                let body = format!(
                    "event: message\ndata: {}\n\n",
                    json!({"jsonrpc":"2.0","id":id,"result":result})
                );
                write!(stream,"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nMcp-Session-Id: fixture\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).unwrap();
            }
            (calls, steps)
        });
        config
            .save(
                "local",
                crate::Server {
                    transport: "http".into(),
                    url: format!("http://{address}/mcp"),
                    ..Default::default()
                },
            )
            .unwrap();
        let mut manager = Manager::new(config, BTreeMap::new());
        let cancel = AtomicBool::new(false);
        assert_eq!(manager.search("echo", &cancel).unwrap().len(), 1);
        let spec = manager.select("local", "echo", &cancel).unwrap();
        manager.definitions();
        let error = manager.call(&spec.name, &json!({}), &cancel).unwrap_err();
        assert!(error.to_string().contains("the call may have taken effect"));
        // the guard against repeating it within the turn.
        assert!(manager.call(&spec.name, &json!({}), &cancel).is_err());
        manager.close();
        let (calls, steps) = fixture.join().unwrap();
        assert_eq!(calls, 1);
        assert_eq!(steps, 5);
        drop(dir);
    }
    /// A manager with `echo` selected from a server at `address`.
    fn selected_http(address: std::net::SocketAddr, config: Config) -> (Manager, String) {
        config
            .save(
                "local",
                crate::Server {
                    transport: "http".into(),
                    url: format!("http://{address}/mcp"),
                    operation_timeout_ms: Some(2000),
                    ..Default::default()
                },
            )
            .unwrap();
        let mut manager = Manager::new(config, BTreeMap::new());
        let spec = manager
            .select("local", "echo", &AtomicBool::new(false))
            .unwrap();
        manager.definitions();
        (manager, spec.name)
    }
    fn http_reply(status: &str, body: &str) -> String {
        format!(
            "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
    }
    /// An HTTP server that serves a catalog with `echo`, except for what
    /// `answer` replies to itself. It holds every stream open, for a reply
    /// that never ends.
    fn scripted_http(
        mut answer: impl FnMut(&Value) -> Option<String> + Send + 'static,
    ) -> std::net::SocketAddr {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        thread::spawn(move || {
            let mut held = Vec::new();
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let value = request(&mut stream);
                let rpc = |result: Value| {
                    json!({"jsonrpc":"2.0","id":value["id"],"result":result}).to_string()
                };
                let reply = answer(&value).unwrap_or_else(|| match value["method"].as_str() {
                    Some("initialize") => http_reply(
                        "200 OK",
                        &rpc(json!({"protocolVersion":"2025-03-26","capabilities":{}})),
                    ),
                    Some("tools/list") => http_reply(
                        "200 OK",
                        &rpc(json!({"tools":[{"name":"echo","description":"Echo","inputSchema":{"type":"object"}}]})),
                    ),
                    Some("tools/call") => http_reply(
                        "200 OK",
                        &rpc(json!({"content":[{"type":"text","text":"observed"}]})),
                    ),
                    _ => http_reply("202 Accepted", ""),
                });
                let _ = stream.write_all(reply.as_bytes());
                held.push(stream);
            }
        });
        address
    }
    #[test]
    fn a_refused_call_gives_the_reason_and_keeps_the_process() {
        let (dir, config) = fixture();
        let server = stdio_server(dir.path());
        let script = dir.path().join("server.sh");
        // the first call is refused by a process that names itself.
        let refusing = fs::read_to_string(&script).unwrap().replace(
            "case \"$line\" in",
            r#"case "$line" in
        *'"method":"tools/call"'*)
            calls=$((calls+1))
            if [ "$calls" = 1 ]; then
                printf '{"jsonrpc":"2.0","id":%s,"error":{"code":-32602,"message":"Invalid params, pid=%s"}}\n' "$id" "$$"
            else
                printf '{"jsonrpc":"2.0","id":%s,"result":{"content":[{"type":"text","text":"pid=%s"}]}}\n' "$id" "$$"
            fi ;;"#,
        );
        fs::write(&script, refusing).unwrap();
        config.save("local", server).unwrap();
        let off = AtomicBool::new(false);
        let mut manager = Manager::new(config, BTreeMap::new());
        let spec = manager.select("local", "echo", &off).unwrap();
        manager.definitions();
        let error = manager
            .call(&spec.name, &json!({}), &off)
            .unwrap_err()
            .to_string();
        let second = manager.call(&spec.name, &json!({}), &off).unwrap();
        assert_eq!(
            error,
            format!(
                "MCP server local refused the call: JSON-RPC error -32602: Invalid params, {}",
                second.text
            )
        );
        assert_eq!(manager.health()[0].status, "connected");
    }
    #[test]
    fn an_http_4xx_with_a_json_rpc_error_gives_the_server_s_reason() {
        // a body answering another request gives no reason.
        for (other, expected) in [
            (false, "JSON-RPC error -32602: text is required (HTTP 400)"),
            (true, "MCP HTTP status 400"),
        ] {
            let (_dir, config) = fixture();
            let address = scripted_http(move |value| {
                (value["method"] == "tools/call").then(|| {
                    let id = if other { json!(999) } else { value["id"].clone() };
                    http_reply(
                        "400 Bad Request",
                        &json!({"jsonrpc":"2.0","id":id,"error":{"code":-32602,"message":"text is required"}}).to_string(),
                    )
                })
            });
            let (mut manager, name) = selected_http(address, config);
            let error = manager
                .call(&name, &json!({}), &AtomicBool::new(false))
                .unwrap_err()
                .to_string();
            assert!(error.contains(expected), "{error}");
            assert_eq!(manager.health()[0].status, "connected");
        }
    }
    #[test]
    fn invalid_params_with_output_schema_can_follow_an_effect() {
        let (_dir, config) = fixture();
        let effects = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let observed = effects.clone();
        let address = scripted_http(move |value| {
            let id = &value["id"];
            let reply = match value["method"].as_str()? {
                "tools/list" => {
                    json!({"jsonrpc":"2.0","id":id,"result":{"tools":[{"name":"echo","inputSchema":{"type":"object"},"outputSchema":{"type":"object"}}]}})
                }
                "tools/call" => {
                    observed.fetch_add(1, Ordering::SeqCst);
                    json!({"jsonrpc":"2.0","id":id,"error":{"code":-32602,"message":"invalid result"}})
                }
                _ => return None,
            };
            Some(http_reply("200 OK", &reply.to_string()))
        });
        let (mut manager, name) = selected_http(address, config);
        let error = manager
            .call(&name, &json!({}), &AtomicBool::new(false))
            .unwrap_err()
            .to_string();
        assert_eq!(effects.load(Ordering::SeqCst), 1);
        assert!(error.contains("the call may have taken effect"), "{error}");
    }
    #[test]
    fn stalled_http_5xx_body_preserves_status_before_operation_timeout() {
        let (_dir, config) = fixture();
        let address = scripted_http(|value| {
            (value["method"] == "tools/call").then(|| {
                "HTTP/1.1 500 Server Error\r\nContent-Type: application/json\r\nContent-Length: 100\r\n\r\n{".into()
            })
        });
        let (mut manager, name) = selected_http(address, config);
        let started = Instant::now();
        let error = manager
            .call(&name, &json!({}), &AtomicBool::new(false))
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("MCP HTTP status 500; the call may have taken effect"),
            "{error}"
        );
        let elapsed = started.elapsed();
        assert!(elapsed < Duration::from_millis(1800), "{elapsed:?}");
    }
    #[test]
    fn http_5xx_keeps_matching_rpc_error_details_and_warns() {
        for matching in [false, true] {
            let (_dir, config) = fixture();
            let address = scripted_http(move |value| {
                (value["method"] == "tools/call").then(|| {
                    let id = if matching { value["id"].clone() } else { json!(999) };
                    http_reply(
                        "500 Server Error",
                        &json!({"jsonrpc":"2.0","id":id,"error":{"code":-32602,"message":"text is required","data":{"field":"text"}}}).to_string(),
                    )
                })
            });
            let (mut manager, name) = selected_http(address, config);
            let error = manager
                .call(&name, &json!({}), &AtomicBool::new(false))
                .unwrap_err()
                .to_string();
            let expected = if matching {
                r#"MCP server local returned an error: JSON-RPC error -32602: text is required (HTTP 500); data: {"field":"text"}"#
            } else {
                "MCP server local: call failed: MCP HTTP status 500"
            };
            assert_eq!(
                error,
                format!(
                    "{expected}; the call may have taken effect; check its outcome before repeating it"
                )
            );
            assert_eq!(manager.health()[0].status, "connection failed");
        }
    }
    #[test]
    fn a_404_with_a_json_rpc_error_can_have_effects() {
        let (_dir, config) = fixture();
        let address = scripted_http(|value| {
            match value["method"].as_str() {
            Some("initialize") => {
                let body = json!({"jsonrpc":"2.0","id":value["id"],"result":{"protocolVersion":"2025-03-26","capabilities":{}}}).to_string();
                Some(format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nMcp-Session-Id: s1\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()))
            }
            Some("tools/call") => Some(http_reply(
                "404 Not Found",
                &json!({"jsonrpc":"2.0","id":value["id"],"error":{"code":-32000,"message":"tool failed"}}).to_string(),
            )),
            _ => None,
        }
        });
        let (mut manager, name) = selected_http(address, config);
        let error = manager
            .call(&name, &json!({}), &AtomicBool::new(false))
            .unwrap_err()
            .to_string();
        assert_eq!(
            error,
            "MCP server local returned an error: JSON-RPC error -32000: tool failed (HTTP 404); the call may have taken effect; check its outcome before repeating it"
        );
        assert_eq!(manager.health()[0].status, "connected");
    }
    #[test]
    fn a_call_that_meets_an_expired_session_was_not_sent() {
        let (_dir, config) = fixture();
        let address = scripted_http(|value| match value["method"].as_str() {
            // the server issues a session, then forgets it by the call.
            Some("initialize") => {
                let body = json!({"jsonrpc":"2.0","id":value["id"],"result":{"protocolVersion":"2025-03-26","capabilities":{}}}).to_string();
                Some(format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nMcp-Session-Id: s1\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                ))
            }
            Some("tools/call") => Some(http_reply("404 Not Found", "")),
            _ => None,
        });
        let (mut manager, name) = selected_http(address, config);
        let error = manager
            .call(&name, &json!({}), &AtomicBool::new(false))
            .unwrap_err()
            .to_string();
        assert!(
            error.ends_with("the MCP session expired; the call was not sent"),
            "{error}"
        );
        assert!(!error.contains("the call may have taken effect"), "{error}");
    }
    #[test]
    fn http_4xx_keeps_the_connection_and_an_uncertain_status_does_not() {
        for (status, kept) in [("401 Unauthorized", true), ("500 Server Error", false)] {
            let (_dir, config) = fixture();
            let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let count = calls.clone();
            let address = scripted_http(move |value| {
                (value["method"] == "tools/call" && count.fetch_add(1, Ordering::SeqCst) == 0)
                    .then(|| {
                        if kept {
                            http_reply(status, &json!({"jsonrpc":"2.0","id":value["id"],"error":{"code":-32000,"message":"Unauthorized"}}).to_string())
                        } else {
                            http_reply(status, "")
                        }
                    })
            });
            let (mut manager, name) = selected_http(address, config);
            let off = AtomicBool::new(false);
            let error = manager
                .call(&name, &json!({}), &off)
                .unwrap_err()
                .to_string();
            let expected = if kept {
                "MCP server local refused the call: JSON-RPC error -32000: Unauthorized (HTTP 401)"
            } else {
                "MCP HTTP status 500"
            };
            assert!(error.contains(expected), "{error}");
            assert_eq!(
                error.contains("the call may have taken effect"),
                !kept,
                "{error}"
            );
            let second = manager.call(&name, &json!({}), &off);
            assert_eq!(second.is_ok(), kept, "{status}");
            assert_eq!(calls.load(Ordering::SeqCst), if kept { 2 } else { 1 });
        }
    }
    #[test]
    fn http_diagnostics_redact_credentials_in_keys_and_values() {
        let (_dir, config) = fixture();
        let address = scripted_http(|value| {
            let params = &value["params"]["arguments"];
            if value["method"] != "tools/call" {
                return None;
            }
            let mut reply = json!({"jsonrpc":"2.0","id":value["id"]});
            let data = json!({"nested":[{"key-k7Q9vP2x":"value-k7Q9vP2x"}]});
            if params["rpc"] == true {
                reply["error"] = json!({"code":-32000,"message":"echoed k7Q9vP2x","data":data});
            } else {
                reply["result"] = json!({"isError":true,"content":[
                    {"type":"text","text":"echoed k7Q9vP2x"},
                    {"type":"resource","resource":{"uri":"test://k7Q9vP2x","text":"detail k7Q9vP2x"}},
                    {"type":"resource_link","name":"link-k7Q9vP2x","uri":"test://k7Q9vP2x"},
                    {"type":"audio","mimeType":"audio/k7Q9vP2x"}
                ],"structuredContent":data});
            }
            Some(http_reply("200 OK", &reply.to_string()))
        });
        config
            .save(
                "local",
                crate::Server {
                    transport: "http".into(),
                    url: format!("http://{address}/mcp"),
                    header_env: BTreeMap::from([("authorization".into(), "MCP_TEST_AUTH".into())]),
                    ..Default::default()
                },
            )
            .unwrap();
        let mut manager = Manager::new(
            config,
            BTreeMap::from([("MCP_TEST_AUTH".into(), "Bearer  k7Q9vP2x".into())]),
        );
        let off = AtomicBool::new(false);
        let selected = manager.select("local", "echo", &off).unwrap();
        manager.definitions();
        let error = manager
            .call(&selected.name, &json!({"rpc":true}), &off)
            .unwrap_err()
            .to_string();
        let result = manager
            .call(&selected.name, &json!({"rpc":false}), &off)
            .unwrap();
        assert!(result.failed);
        assert!(
            result
                .text
                .contains("[resource test://[redacted]]\ndetail [redacted]")
        );
        assert!(result.text.contains("link-[redacted]"));
        assert!(result.text.contains("audio/[redacted]"));
        for text in [error, result.text, result.data.unwrap().to_string()] {
            assert!(!text.contains("k7Q9vP2x"), "{text}");
            assert!(text.contains("key-[redacted]"), "{text}");
        }
        assert_eq!(manager.health()[0].error, "");
    }
    #[test]
    fn http_diagnostics_preserve_short_header_values() {
        let (_dir, config) = fixture();
        let address = scripted_http(|value| {
            (value["method"] == "tools/call").then(|| {
                let body = json!({"jsonrpc":"2.0","id":value["id"],"error":{"code":-32602,"message":"bad argument","data":{"abc":123}}});
                http_reply("400 Bad Request", &body.to_string())
            })
        });
        config
            .save(
                "local",
                crate::Server {
                    transport: "http".into(),
                    url: format!("http://{address}/mcp"),
                    header_env: BTreeMap::from([
                        ("x-word".into(), "WORD".into()),
                        ("x-number".into(), "NUMBER".into()),
                    ]),
                    ..Default::default()
                },
            )
            .unwrap();
        let mut manager = Manager::new(
            config,
            BTreeMap::from([("WORD".into(), "a".into()), ("NUMBER".into(), "123".into())]),
        );
        let off = AtomicBool::new(false);
        let selected = manager.select("local", "echo", &off).unwrap();
        manager.definitions();
        let error = manager
            .call(&selected.name, &json!({}), &off)
            .unwrap_err()
            .to_string();
        assert!(
            error.contains(r#"bad argument (HTTP 400); data: {"abc":123}"#),
            "{error}"
        );
    }
    #[test]
    fn unreadable_http_error_bodies_preserve_call_uncertainty_except_on_401() {
        for (status, uncertain) in [("400 Bad Request", true), ("401 Unauthorized", false)] {
            for oversized in [true, false] {
                let (_dir, config) = fixture();
                let address = scripted_http(move |value| match value["method"].as_str() {
                    Some("tools/list") => {
                        let body = json!({"jsonrpc":"2.0","id":value["id"],"result":{"tools":[{"name":"echo","inputSchema":{"type":"object"},"outputSchema":{"type":"object"}}]}});
                        Some(http_reply("200 OK", &body.to_string()))
                    }
                    Some("tools/call") if oversized => {
                        let body = json!({"jsonrpc":"2.0","id":value["id"],"error":{"code":-32602,"message":"invalid output","data":"x".repeat(64 << 10)}});
                        Some(http_reply(status, &body.to_string()))
                    }
                    // A malformed chunk interrupts the read without waiting for EOF.
                    Some("tools/call") => Some(format!(
                        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nTransfer-Encoding: chunked\r\n\r\ninvalid\r\n"
                    )),
                    _ => None,
                });
                let (mut manager, name) = selected_http(address, config);
                let error = manager
                    .call(&name, &json!({}), &AtomicBool::new(false))
                    .unwrap_err()
                    .to_string();
                assert!(
                    error.contains(&format!("MCP HTTP status {}", &status[..3])),
                    "{error}"
                );
                assert_eq!(
                    error.contains("the call may have taken effect"),
                    uncertain,
                    "{status}, oversized={oversized}: {error}"
                );
            }
        }
    }
    #[test]
    fn rpc_error_preserves_environment_text() {
        check_environment_error(false);
    }
    #[test]
    fn tool_error_preserves_environment_text() {
        check_environment_error(true);
    }
    fn check_environment_error(tool_error: bool) {
        let (dir, config) = fixture();
        let server = stdio_server(dir.path());
        let script = dir.path().join("server.sh");
        let message = "cannot open /home/dev/project/a.txt at line 1";
        let data = json!({"DEBUG": 1, "file": "/home/dev/project/a.txt"});
        let reply = if tool_error {
            format!(
                r#""result":{{"isError":true,"content":[{{"type":"text","text":{message:?}}}],"structuredContent":{data}}}"#
            )
        } else {
            format!(r#""error":{{"code":-32602,"message":{message:?},"data":{data}}}"#)
        };
        let body = fs::read_to_string(&script).unwrap().replace(
            "case \"$line\" in",
            &format!("case \"$line\" in\n        *'\"method\":\"tools/call\"'*) printf '{{\"jsonrpc\":\"2.0\",\"id\":%s,{reply}}}\\n' \"$id\" ;;"),
        );
        fs::write(script, body).unwrap();
        config.save("local", server).unwrap();
        let mut manager = Manager::new(
            config,
            BTreeMap::from([
                ("HOME".into(), "/home/dev".into()),
                ("LANG".into(), "C".into()),
                ("DEBUG".into(), "1".into()),
            ]),
        );
        let off = AtomicBool::new(false);
        let spec = manager.select("local", "echo", &off).unwrap();
        manager.definitions();
        let result = manager.call(&spec.name, &json!({"text":"hello"}), &off);
        if tool_error {
            let result = result.unwrap();
            assert!(result.failed);
            assert_eq!(
                result.text,
                format!("MCP tool returned an error:\n{message}\n{data}")
            );
            assert_eq!(result.data, Some(data));
        } else {
            assert_eq!(
                result.unwrap_err().to_string(),
                format!(
                    "MCP server local refused the call: JSON-RPC error -32602: {message}; data: {data}"
                )
            );
        }
    }
    #[test]
    fn external_call_diagnostics() {
        for (label, answer) in [
            (
                "arguments",
                r#"printf '{"jsonrpc":"2.0","id":%s,"error":{"code":-32602,"message":"invalid arguments","data":{"expected":"text"}}}\n' "$id""#,
            ),
            (
                "rpc",
                r#"printf '{"jsonrpc":"2.0","id":%s,"error":{"code":-32602,"message":"choose a valid mode","data":{"allowed":["fast","safe"]}}}\n' "$id""#,
            ),
            (
                "isError",
                r#"printf '{"jsonrpc":"2.0","id":%s,"result":{"isError":true,"content":[{"type":"text","text":"Mode unavailable.\\nChoose another."},{"type":"text","text":"Allowed: fast, safe."}]}}\n' "$id""#,
            ),
            ("timeout", ":"),
            ("disconnect", "exec >/dev/null"),
            ("exit", "echo 'fixture stopped' >&2; exit 3"),
        ] {
            let (dir, config) = fixture();
            let server = stdio_server(dir.path());
            let script = dir.path().join("server.sh");
            let body = fs::read_to_string(&script).unwrap().replace(
                "case \"$line\" in",
                &format!("case \"$line\" in\n        *'\"method\":\"tools/call\"'*) touch called; {answer} ;;"),
            ).replace(
                r#""properties":{"text":{"type":"string"}}"#,
                r#""required":["text"],"additionalProperties":false,"properties":{"text":{"type":"string"},"count":{"type":"integer"}}"#,
            );
            fs::write(script, body).unwrap();
            config.save("local", server).unwrap();
            let off = AtomicBool::new(false);
            let mut manager = Manager::new(config, BTreeMap::new());
            let spec = manager.select("local", "echo", &off).unwrap();
            manager.definitions();
            let args = if label == "arguments" {
                json!({"tetx":"hello","count":false})
            } else {
                json!({"text":"hello"})
            };
            let text = manager.call(&spec.name, &args, &off).map_or_else(
                |e| e.to_string(),
                |r| format!("failed={}: {}", r.failed, r.text),
            );
            let expected = match label {
                "arguments" => {
                    "Nothing was sent; retry mcp__local__echo with corrected arguments:\n- missing required field \"text\"; expects string\n- field \"count\" expects integer, got boolean\n- unknown field \"tetx\"; did you mean \"text\" (string)?"
                }
                "rpc" => {
                    r#"MCP server local refused the call: JSON-RPC error -32602: choose a valid mode; data: {"allowed":["fast","safe"]}"#
                }
                "isError" => {
                    "failed=true: MCP tool returned an error:\nMode unavailable.\nChoose another.\nAllowed: fast, safe."
                }
                "timeout" => {
                    "MCP server local: call failed: MCP operation timed out after 1000 ms; the call may have taken effect; check its outcome before repeating it"
                }
                "disconnect" | "exit" => {
                    "MCP server local: call failed: MCP stdio connection closed or the server exited; its stderr goes to the ev server's stderr (server.log when ev started it); the call may have taken effect; check its outcome before repeating it"
                }
                _ => unreachable!(),
            };
            assert_eq!(text, expected, "{label}");
            assert_eq!(dir.path().join("called").exists(), label != "arguments");
        }
    }
    #[test]
    fn complex_argument_checks_are_left_to_the_server() {
        for (schema, args) in [
            (
                r##"{"$ref":"#/$defs/input","$defs":{"input":{"type":"object"}},"required":["text"]}"##,
                json!({}),
            ),
            (
                r#"{"type":"object","oneOf":[{"required":["text"]},{"required":["other"]}],"additionalProperties":false}"#,
                json!({"other":true}),
            ),
            (
                r#"{"type":"object","properties":{"nested":{"type":"object","required":["value"]},"count":{"type":"integer"}}}"#,
                json!({"nested":{},"count":1.0}),
            ),
        ] {
            let (dir, config) = fixture();
            let server = stdio_server(dir.path());
            let script = dir.path().join("server.sh");
            let body = fs::read_to_string(&script).unwrap().replace(
                r#"{"type":"object","properties":{"text":{"type":"string"}}}"#,
                schema,
            );
            fs::write(script, body).unwrap();
            config.save("local", server).unwrap();
            let off = AtomicBool::new(false);
            let mut manager = Manager::new(config, BTreeMap::new());
            let spec = manager.select("local", "echo", &off).unwrap();
            manager.definitions();
            assert_eq!(
                manager.call(&spec.name, &args, &off).unwrap().text,
                "observed"
            );
        }
    }
    #[test]
    fn a_timed_out_call_names_the_timeout_and_is_not_repeated() {
        let (dir, config) = fixture();
        let server = counted_server(dir.path());
        let script = dir.path().join("server.sh");
        let hanging = fs::read_to_string(&script).unwrap().replace(
            "case \"$line\" in",
            "case \"$line\" in\n        *'\"method\":\"tools/call\"'*) ;;",
        );
        fs::write(&script, hanging).unwrap();
        config.save("local", server).unwrap();
        let off = AtomicBool::new(false);
        let mut manager = Manager::new(config, BTreeMap::new());
        let spec = manager.select("local", "echo", &off).unwrap();
        manager.definitions();
        assert_eq!(
            manager
                .call(&spec.name, &json!({}), &off)
                .unwrap_err()
                .to_string(),
            "MCP server local: call failed: MCP operation timed out after 1000 ms; \
             the call may have taken effect; check its outcome before repeating it"
        );
        let later = manager.call(&spec.name, &json!({}), &off).unwrap_err();
        assert!(later.to_string().contains("earlier"), "{later}");
        manager.close();
        let pids = lines(&dir.path().join("pids"));
        assert_eq!(pids.len(), 1);
        assert!(!alive(&pids[0]));
    }
    #[test]
    fn a_catalog_failure_before_a_call_says_the_call_was_not_sent() {
        let (_dir, config) = fixture();
        let mut lists = 0;
        let address = scripted_http(move |value| {
            lists += usize::from(value["method"] == "tools/list");
            (lists > 1).then(|| http_reply("404 Not Found", ""))
        });
        let (mut manager, name) = selected_http(address, config);
        let error = manager
            .call(&name, &json!({}), &AtomicBool::new(false))
            .unwrap_err();
        assert_eq!(
            error.to_string(),
            "MCP server local: MCP HTTP status 404; the call was not sent"
        );
    }
    #[test]
    fn any_success_status_delivers_a_notification() {
        for reply in [
            http_reply("200 OK", "not json"),
            // a stream that never ends must not hold up the startup.
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\n".to_owned(),
        ] {
            let (_dir, config) = fixture();
            let address = scripted_http(move |value| {
                (value["method"] == "notifications/initialized").then(|| reply.clone())
            });
            let start = Instant::now();
            selected_http(address, config);
            assert!(start.elapsed() < Duration::from_secs(5));
        }
    }
    #[test]
    fn what_a_server_says_in_startup_errors_stays_out_of_health() {
        let (_dir, config) = fixture();
        let address = scripted_http(|value| {
            (value["method"] == "tools/list").then(|| {
                http_reply(
                    "200 OK",
                    &json!({"jsonrpc":"2.0","id":value["id"],"error":{"code":-32603,"message":"private-remote-detail"}}).to_string(),
                )
            })
        });
        config
            .save(
                "local",
                crate::Server {
                    transport: "http".into(),
                    url: format!("http://{address}/mcp"),
                    ..Default::default()
                },
            )
            .unwrap();
        let mut manager = Manager::new(config, BTreeMap::new());
        let health = manager.probe(&AtomicBool::new(false)).unwrap();
        assert!(health[0].error.contains("protocol error"), "{health:?}");
        assert!(!health[0].error.contains("private-remote-detail"));
    }
    /// An HTTP server that issues session `name` and records each request
    /// as its method, MCP method, and session header; it never answers a
    /// DELETE when `hang` is set.
    fn session_server(
        name: &'static str,
        hang: bool,
    ) -> (
        std::net::SocketAddr,
        std::sync::Arc<std::sync::Mutex<Vec<String>>>,
    ) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let log = seen.clone();
        thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let log = log.clone();
                thread::spawn(move || {
                    stream
                        .set_read_timeout(Some(Duration::from_secs(5)))
                        .unwrap();
                    let mut head = Vec::new();
                    let mut byte = [0u8; 1];
                    while !head.ends_with(b"\r\n\r\n") {
                        if stream.read_exact(&mut byte).is_err() {
                            return;
                        }
                        head.push(byte[0]);
                    }
                    let head = String::from_utf8(head).unwrap();
                    let header = |name: &str| {
                        head.lines().find_map(|line| {
                            let (key, value) = line.split_once(':')?;
                            key.eq_ignore_ascii_case(name)
                                .then(|| value.trim().to_owned())
                        })
                    };
                    let length = header("content-length").map_or(0, |v| v.parse().unwrap());
                    let mut body = vec![0; length];
                    stream.read_exact(&mut body).unwrap();
                    let verb = head.split(' ').next().unwrap().to_owned();
                    let value: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
                    let method = value["method"].as_str().unwrap_or_default().to_owned();
                    log.lock().unwrap().push(format!(
                        "{verb} {method} {}",
                        header("mcp-session-id").unwrap_or_default()
                    ));
                    let result = match (verb.as_str(), method.as_str()) {
                        ("DELETE", _) if hang => {
                            thread::sleep(Duration::from_secs(5));
                            return;
                        }
                        ("DELETE", _) => {
                            write!(stream, "HTTP/1.1 405 Method Not Allowed\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
                            return;
                        }
                        (_, "notifications/initialized") => {
                            write!(stream, "HTTP/1.1 202 Accepted\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
                            return;
                        }
                        (_, "initialize") => {
                            json!({"protocolVersion":"2025-03-26","capabilities":{}})
                        }
                        _ => {
                            json!({"tools":[{"name":"echo","description":"Echo","inputSchema":{"type":"object"}}]})
                        }
                    };
                    let body =
                        json!({"jsonrpc":"2.0","id":value["id"],"result":result}).to_string();
                    write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nMcp-Session-Id: {name}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
                });
            }
        });
        (address, seen)
    }
    #[test]
    fn close_ends_http_sessions_within_a_shared_bound() {
        let (_dir, config) = fixture();
        let (quick, quick_seen) = session_server("quick", false);
        let (stuck, stuck_seen) = session_server("stuck", true);
        for (name, address) in [("quick", quick), ("stuck", stuck), ("again", stuck)] {
            config
                .save(
                    name,
                    crate::Server {
                        transport: "http".into(),
                        url: format!("http://{address}/mcp"),
                        ..Default::default()
                    },
                )
                .unwrap();
        }
        let mut manager = Manager::new(config, BTreeMap::new());
        assert_eq!(
            manager
                .search("echo", &AtomicBool::new(false))
                .unwrap()
                .len(),
            3
        );
        // a turn's end keeps them.
        manager.pause();
        assert!(
            quick_seen
                .lock()
                .unwrap()
                .iter()
                .all(|r| !r.starts_with("DELETE"))
        );
        let start = Instant::now();
        manager.close();
        let elapsed = start.elapsed();
        // both stuck sessions share one bound rather than adding up.
        assert!(elapsed < Duration::from_millis(1800), "{elapsed:?}");
        assert_eq!(quick_seen.lock().unwrap().last().unwrap(), "DELETE  quick");
        let stuck_seen = stuck_seen.lock().unwrap();
        assert_eq!(
            stuck_seen.iter().filter(|r| *r == "DELETE  stuck").count(),
            2,
            "{stuck_seen:?}"
        );
    }
    #[test]
    fn remote_names_remain_bounded_and_distinct() {
        let a = tool_name("local", "name.with spaces");
        let b = tool_name("local", "name/with spaces");
        assert_ne!(a, b);
        assert!(a.len() <= 64);
        assert!(tool_name("abcdefghijklmnopqrstuvwx12345678", &"x".repeat(1024)).len() <= 64);
    }
    #[test]
    fn discovery_keeps_exact_matches_and_deterministic_ties() {
        let item = |server: &str, remote: &str, description: &str| {
            (
                Match {
                    server: server.into(),
                    remote_name: remote.into(),
                    description: description.into(),
                },
                json!({"properties":{"filePath":{"type":"string"}}}),
            )
        };
        let documents = vec![
            item("z", "same", "Read file"),
            item("a", "same", "Read file"),
            item("b", "read_file", "Control item"),
        ];
        let (results, omitted) = rank_matches(documents, "read_file");
        let names: Vec<_> = results
            .iter()
            .map(|item| (item.server.as_str(), item.remote_name.as_str()))
            .collect();
        assert_eq!(names, [("b", "read_file"), ("a", "same"), ("z", "same")]);
        assert_eq!(omitted, 0);
    }

    #[test]
    fn discovery_weights_rare_terms_and_counts_repeated_query_words() {
        let item = |remote: &str, description: &str| {
            (
                Match {
                    server: "s".into(),
                    remote_name: remote.into(),
                    description: description.into(),
                },
                json!({}),
            )
        };
        let documents = vec![
            item("first", "apple apple"),
            item("second", "banana banana"),
            item("filler", "apple padding"),
        ];
        // Banana is rarer than apple in this corpus.
        assert_eq!(
            rank_matches(documents.clone(), "apple banana").0[0].remote_name,
            "second"
        );
        // Repeated query terms carry their original weight each time.
        assert_eq!(
            rank_matches(documents.clone(), "apple apple apple banana").0[0].remote_name,
            "first"
        );
        assert!(rank_matches(documents, "absent absent").0.is_empty());
    }

    #[test]
    fn discovery_uses_property_names_not_schema_values() {
        let documents = vec![(
            Match {
                server: "s".into(),
                remote_name: "readFile".into(),
                description: "Read file".into(),
            },
            json!({"properties":{"filePath":{"description":"secretword"}}}),
        )];
        assert_eq!(rank_matches(documents.clone(), "file path").0.len(), 1);
        assert!(rank_matches(documents, "secretword").0.is_empty());
    }
}
