//! Recoverable workflow dispatch and source-version queues.
use super::{
    Arc, AtomicBool, AuthoritativeState, BTreeMap, BTreeSet, Background, ChronoDuration,
    Deserialize, HashMap, Job, Path, Result, RunResult, Serialize, Session, SessionError, Settings,
    Time, Utc, Value, WorkflowSources, execution_id, json, lock, provider_error, sources,
    store_error, text, workflow_input,
};
use std::io::{BufRead as _, Read as _};

impl Background {
    /// Restores committed dispatches independently of current definitions. An
    /// invalid run directory fences that workflow while other definitions run.
    pub fn recover_workflows(&self, cancel: &AtomicBool) -> Result<()> {
        for info in self.manager.list()? {
            self.check_cancel(cancel)?;
            if !info["routine"].is_object()
                || text(&info, "status") == "closed"
                || info["workflow_pending"].as_bool() == Some(false)
            {
                continue;
            }
            let id = text(&info, "id");
            let session = self.manager.get(id)?;
            let (workflow, pending) = {
                let owner = lock(&session.inner);
                let routine = &owner.state.session["routine"];
                if owner.state.closed || !routine.is_object() {
                    continue;
                }
                let input = routine
                    .get("input")
                    .filter(|input| input.is_object())
                    .filter(|input| !owner.state.seen(text(input, "id")))
                    .cloned();
                (text(routine, "id").to_owned(), input)
            };
            if let Some(input) = pending {
                let result = Self::recover_input(&session, input);
                if let Err(error) = result {
                    let previous = self.results.get("jobs", &workflow).map_err(store_error)?;
                    if previous.as_ref().is_none_or(|previous| {
                        previous.marker != "poll" || previous.error != error.to_string()
                    }) {
                        self.save_result("jobs", &workflow, "poll", previous.as_ref(), Err(error))?;
                    }
                }
            }
        }
        Ok(())
    }
    fn recover_input(session: &Arc<Session>, input: Value) -> Result<()> {
        if !Path::new(&session.cwd()).is_dir() {
            return Err(SessionError::conflict(
                "restore the workflow run directory before retrying",
            ));
        }
        session.claim("routine")?;
        session.submit("routine", serde_json::from_value(input)?)
    }
    fn workflow_active(&self, id: &str) -> Result<bool> {
        for info in self.manager.list()? {
            if text(&info["routine"], "id") != id || text(&info, "status") == "closed" {
                continue;
            }
            // a settled run needs no load: its summary shows no turn, no
            // queued input, and no undelivered workflow input.
            if text(&info, "turn").is_empty()
                && info["queued"].as_u64() == Some(0)
                && info["workflow_pending"] == false
            {
                continue;
            }
            let session = self.manager.get(text(&info, "id"))?;
            let owner = lock(&session.inner);
            if text(&owner.state.session["routine"], "id") != id || owner.state.closed {
                continue;
            }
            let input = &owner.state.session["routine"]["input"];
            if owner.state.turn.is_some()
                || !owner.state.queue().is_empty()
                || (input.is_object() && !owner.state.seen(text(input, "id")))
            {
                return Ok(true);
            }
        }
        Ok(false)
    }
    fn workflow_seen(&self, id: &str) -> bool {
        if lock(&self.manager.sessions).contains_key(id) {
            return true;
        }
        let Ok(file) =
            ev_store::fs::open_file(&self.manager.path(id), ev_store::fs::OpenMode::ReadOnly)
        else {
            return false;
        };
        let mut first = String::new();
        if std::io::BufReader::new(file.take(2 << 20))
            .read_line(&mut first)
            .is_err()
            || !first.ends_with('\n')
        {
            return false;
        }
        let Ok(event) = serde_json::from_str::<Value>(&first) else {
            return false;
        };
        let mut state = AuthoritativeState::default();
        state.apply(&event).is_ok() && text(&state.session, "id") == id
    }
    pub fn next_workflow(&self, job: &Job) -> Result<Option<Time>> {
        if !job.enabled || !job.trigger.clone().unwrap_or_default().scheduled() {
            return Ok(None);
        }
        let previous = self.results.get("jobs", &job.id).map_err(store_error)?;
        let base = job.updated.or(job.created).unwrap_or_else(|| self.now());
        if let Some(previous) = &previous
            && !previous.error.is_empty()
            && previous.time >= base
            && let Ok(slot) = previous.marker.parse::<Time>()
        {
            return Ok(Some(slot));
        }
        if let Some(at) = job.schedule.at {
            return Ok(
                if previous
                    .as_ref()
                    .is_none_or(|previous| previous.time < base || !previous.error.is_empty())
                {
                    Some(at)
                } else {
                    None
                },
            );
        }
        let base = previous
            .as_ref()
            .map_or(base, |previous| previous.time.max(base));
        job.schedule.next(base).map(Some).map_err(store_error)
    }
    pub fn preview_workflow(&self, id: &str) -> Result<Value> {
        let job = self
            .jobs
            .get(id)
            .map_err(store_error)?
            .ok_or_else(SessionError::not_found)?;
        let input = workflow_input(&job, &execution_id(&job.id, "preview"), None);
        Ok(
            json!({"input":input,"text":input["text"],"cwd":job.cwd,"permissions":"ask","next":self.next_workflow(&job)?}),
        )
    }
    pub fn run_workflow(&self, id: &str, cancel: &AtomicBool) -> Result<Value> {
        let _slot = self.acquire(&self.slot, cancel)?;
        let job = self
            .jobs
            .get(id)
            .map_err(store_error)?
            .ok_or_else(SessionError::not_found)?;
        if !job.trigger.clone().unwrap_or_default().scheduled() {
            return Err(SessionError::invalid(
                "event workflows require a real source and cannot run now",
            ));
        }
        if self.workflow_active(id)? {
            return Err(SessionError::conflict(
                "this workflow already has an unsettled run",
            ));
        }
        let at = {
            let mut state = lock(&self.state);
            *state.asked.entry(id.into()).or_insert_with(|| self.now())
        };
        let marker = format!("now:{}", stamp(at));
        self.dispatch_workflow(&job, &marker, None, cancel)
    }
    pub(super) fn tick_workflows(&self, cancel: &AtomicBool) -> Result<()> {
        for job in self.jobs.list().map_err(store_error)? {
            self.check_cancel(cancel)?;
            if self.workflow_active(&job.id)? {
                continue;
            }
            let trigger = job.trigger.clone().unwrap_or_default();
            let target = if trigger.scheduled() {
                if let Some(at) = lock(&self.state).asked.get(&job.id).copied() {
                    Some((format!("now:{}", stamp(at)), None))
                } else {
                    self.next_workflow(&job)?
                        .filter(|next| *next <= self.now())
                        .map(|next| (stamp(next), None))
                }
            } else if job.enabled {
                match self.workflow_sources(&job, cancel) {
                    Ok(sources) => sources.into_iter().find_map(|source| {
                        let marker = format!(
                            "{}:{}:{}",
                            text(&source, "kind"),
                            text(&source, "id"),
                            text(&source, "version")
                        );
                        if self.workflow_seen(&execution_id(&job.id, &marker)) {
                            None
                        } else {
                            Some((marker, Some(source)))
                        }
                    }),
                    Err(error) => {
                        let previous = self.results.get("jobs", &job.id).map_err(store_error)?;
                        self.save_result("jobs", &job.id, "poll", previous.as_ref(), Err(error))?;
                        if trigger.kind == "github" {
                            self.github_observations(&job, Vec::new())
                                .ok()
                                .and_then(|sources| {
                                    sources.into_iter().find_map(|source| {
                                        let marker = format!(
                                            "{}:{}:{}",
                                            text(&source, "kind"),
                                            text(&source, "id"),
                                            text(&source, "version")
                                        );
                                        (!self.workflow_seen(&execution_id(&job.id, &marker)))
                                            .then_some((marker, Some(source)))
                                    })
                                })
                        } else {
                            None
                        }
                    }
                }
            } else {
                None
            };
            let Some((marker, source)) = target else {
                continue;
            };
            let previous = self.results.get("jobs", &job.id).map_err(store_error)?;
            if previous.as_ref().is_some_and(|previous| {
                previous.marker == marker
                    && !previous.error.is_empty()
                    && self.now().signed_duration_since(previous.time) < ChronoDuration::minutes(30)
            }) {
                continue;
            }
            let result = self.dispatch_workflow(&job, &marker, source.as_ref(), cancel);
            if self.cancelled(cancel) {
                return self.check_cancel(cancel);
            }
            if result.is_err() {
                self.save_result("jobs", &job.id, &marker, previous.as_ref(), result)?;
            }
        }
        Ok(())
    }
    fn dispatch_workflow(
        &self,
        job: &Job,
        marker: &str,
        source: Option<&Value>,
        cancel: &AtomicBool,
    ) -> Result<Value> {
        self.check_cancel(cancel)?;
        if source.is_some() {
            let current = self
                .jobs
                .get(&job.id)
                .map_err(store_error)?
                .ok_or_else(SessionError::not_found)?;
            if !current.enabled || current.activated != job.activated {
                return Err(SessionError::conflict(
                    "workflow trigger changed before dispatch; waiting for a fresh poll",
                ));
            }
        }
        let now = self.now();
        {
            let mut state = lock(&self.state);
            let runs = state.runs.entry("jobs".into()).or_default();
            runs.retain(|at| now.signed_duration_since(*at) < ChronoDuration::hours(1));
            if runs.len() >= 30 {
                return Err(SessionError::conflict(
                    "the workflow hourly budget is exhausted; try again later",
                ));
            }
            runs.push(now);
        }
        let run_id = execution_id(&job.id, marker);
        let input = workflow_input(job, &run_id, source);
        let settings = if self.manager.config.runtime.is_some() {
            Settings {
                provider: "test".into(),
                model: job.model.clone(),
                effort: job.effort.clone(),
                permissions: "ask".into(),
            }
        } else {
            let (connection, assignment) = self
                .provider_store()
                .resolve("work")
                .map_err(provider_error)?;
            Settings {
                provider: connection.id,
                model: if job.model.is_empty() {
                    assignment.model
                } else {
                    job.model.clone()
                },
                effort: if job.effort.is_empty() {
                    assignment.effort
                } else {
                    job.effort.clone()
                },
                permissions: "ask".into(),
            }
        };
        let environment = self
            .manager
            .config
            .provider
            .environment
            .iter()
            .map(|(k, v)| format!("{k}={v}"))
            .collect();
        let session=self.manager.create_raw(json!({"id":run_id,"cwd":job.cwd,"settings":settings,"routine":{"id":job.id,"name":job.name,"source":source,"input":input}}),environment)?;
        let pending = {
            let owner = lock(&session.inner);
            let input = &owner.state.session["routine"]["input"];
            (!owner.state.closed && !owner.state.seen(text(input, "id"))).then(|| input.clone())
        };
        if let Some(input) = pending {
            Self::recover_input(&session, input)?;
        }
        self.results
            .put(RunResult {
                routine: "jobs".into(),
                target: job.id.clone(),
                marker: marker.into(),
                time: self.now(),
                data: json!({"session":run_id}),
                error: String::new(),
            })
            .map_err(store_error)?;
        lock(&self.state).asked.remove(&job.id);
        Ok(json!({"session":run_id}))
    }
    fn workflow_sources(&self, job: &Job, cancel: &AtomicBool) -> Result<Vec<Value>> {
        let trigger = job.trigger.clone().unwrap_or_default();
        let sources = if trigger.kind == "archive" {
            self.archive_sources(&trigger)?
        } else if let Some(sources) = &self.config.sources {
            sources.poll(job, cancel)?
        } else {
            sources::NativeSources {
                environment: self.manager.config.provider.environment.clone(),
            }
            .poll(job, cancel)?
        };
        if trigger.kind == "github" {
            return self.github_observations(job, sources);
        }
        let cutoff = job.activated.or(job.created);
        Ok(sources
            .into_iter()
            .filter(|source| {
                cutoff.is_none_or(|cutoff| {
                    source["time"]
                        .as_str()
                        .and_then(|s| s.parse::<Time>().ok())
                        .is_some_and(|time| time > cutoff)
                })
            })
            .collect())
    }
    fn archive_sources(&self, trigger: &ev_store::routine::Trigger) -> Result<Vec<Value>> {
        let infos = self.manager.list()?;
        let mut states = HashMap::new();
        for info in &infos {
            states.insert(
                text(info, "id").to_owned(),
                (
                    info.clone(),
                    info.get("review")
                        .filter(|value| value.is_object())
                        .cloned(),
                    info.get("archive")
                        .filter(|value| value.is_object())
                        .cloned(),
                ),
            );
        }
        let mut sources = Vec::new();
        for (id, (header, review, archive)) in &states {
            let Some(review) = review else {
                continue;
            };
            let Some(archive) = archive else {
                continue;
            };
            if archive["complete"].as_bool() != Some(true)
                || archive["keep_workspace"].as_bool() == Some(true)
                || !ev_store::routine::archive_matches(trigger, review)
            {
                continue;
            }
            let mut current = header;
            let mut seen = BTreeSet::new();
            let mut automation = false;
            loop {
                if current["routine"].is_object() || !seen.insert(text(current, "id").to_owned()) {
                    automation = true;
                    break;
                }
                let ancestor = if current["parent"].is_object() {
                    text(&current["parent"], "session")
                } else {
                    text(&current["fork"], "session")
                };
                if ancestor.is_empty() {
                    break;
                }
                let Some((parent, _, _)) = states.get(ancestor) else {
                    automation = true;
                    break;
                };
                current = parent;
            }
            if automation {
                continue;
            }
            let info = infos
                .iter()
                .find(|info| text(info, "id") == id)
                .expect("listed archive");
            sources.push(json!({"kind":"archive","id":id,"version":review["time"],"title":info["title"],"summary":review["summary"],"labels":review["labels"],"time":review["time"],"record":self.manager.path(id)}));
        }
        sources.sort_by(|a, b| text(a, "id").cmp(text(b, "id")));
        Ok(sources)
    }
    fn source_index(&self, job: &Job) -> Result<SourceIndex> {
        let previous = self
            .results
            .get("workflow-sources", &job.id)
            .map_err(store_error)?;
        let activation = job.activated.or(job.created);
        let index = if let Some(previous) = previous {
            let index: SourceIndex = serde_json::from_value(previous.data).map_err(|error| {
                SessionError::invalid(format!("invalid workflow source queue: {error}"))
            })?;
            if index.activation == activation {
                index
            } else {
                SourceIndex {
                    activation,
                    entities: BTreeMap::new(),
                }
            }
        } else {
            SourceIndex {
                activation,
                entities: BTreeMap::new(),
            }
        };
        if index.entities.len() > 1024
            || index
                .entities
                .values()
                .map(|entity| entity.pending.len())
                .sum::<usize>()
                > 128
            || serde_json::to_vec(&index)?.len() > 1 << 20
        {
            return Err(SessionError::conflict(
                "stored workflow observation queue exceeds its bounds",
            ));
        }
        Ok(index)
    }
    pub(super) fn github_observations(&self, job: &Job, sources: Vec<Value>) -> Result<Vec<Value>> {
        let activation = job.activated.or(job.created);
        let mut index = self.source_index(job)?;
        for entity in index.entities.values_mut() {
            entity.pending.retain(|source| {
                let marker = format!(
                    "{}:{}:{}",
                    text(source, "kind"),
                    text(source, "id"),
                    text(source, "version")
                );
                !self.workflow_seen(&execution_id(&job.id, &marker))
            });
        }
        let mut candidate = index.clone();
        for source in sources {
            let id = text(&source, "id").to_owned();
            let version = text(&source, "version").to_owned();
            let exists = candidate.entities.contains_key(&id);
            let entity = candidate.entities.entry(id.clone()).or_default();
            if entity.hash == version {
                continue;
            }
            entity.hash.clone_from(&version);
            entity.sequence = entity
                .sequence
                .checked_add(1)
                .ok_or_else(|| SessionError::conflict("workflow observation sequence exhausted"))?;
            let after = activation.is_none_or(|cutoff| {
                source["time"]
                    .as_str()
                    .and_then(|s| s.parse::<Time>().ok())
                    .is_some_and(|time| time > cutoff)
            });
            if exists || after {
                let mut source = source;
                let key = activation.map_or_else(String::new, stamp);
                source["version"] = json!(execution_id(
                    &key,
                    &format!("{id}:{}:{version}", entity.sequence)
                ));
                entity.pending.push(source);
            }
        }
        let pending: usize = candidate
            .entities
            .values()
            .map(|entry| entry.pending.len())
            .sum();
        if pending > 128
            || candidate.entities.len() > 1024
            || serde_json::to_vec(&candidate)?.len() > 1 << 20
        {
            self.results
                .put(RunResult {
                    routine: "workflow-sources".into(),
                    target: job.id.clone(),
                    time: self.now(),
                    data: json!(index),
                    ..Default::default()
                })
                .map_err(store_error)?;
            return Err(SessionError::conflict(
                "workflow observation queue is full; drain pending runs or narrow and reactivate the workflow",
            ));
        }
        index = candidate;
        self.results
            .put(RunResult {
                routine: "workflow-sources".into(),
                target: job.id.clone(),
                time: self.now(),
                data: json!(index),
                ..Default::default()
            })
            .map_err(store_error)?;
        Ok(index
            .entities
            .values()
            .filter_map(|entity| entity.pending.first().cloned())
            .collect())
    }
}
#[derive(Clone, Default, Serialize, Deserialize)]
struct SourceIndex {
    activation: Option<Time>,
    entities: BTreeMap<String, SourceEntity>,
}
#[derive(Clone, Default, Serialize, Deserialize)]
struct SourceEntity {
    hash: String,
    sequence: u64,
    #[serde(default)]
    pending: Vec<Value>,
}
pub(super) fn stamp(time: Time) -> String {
    time.with_timezone(&Utc)
        .to_rfc3339_opts(chrono::SecondsFormat::AutoSi, true)
}
