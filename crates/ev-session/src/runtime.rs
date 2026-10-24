use crate::{
    Arc, AtomicBool, Duration, Inner, Input, Ordering, PathBuf, Result, Session, SessionError,
    Settings, Value, frame, json, lock, new_id, text,
};
use ev_protocol::model::{Message, ToolCall, ToolSpec, Usage};
use ev_provider::{Progress, Provider, Request};
use std::{
    collections::BTreeSet,
    panic::{AssertUnwindSafe, catch_unwind},
    thread,
    time::Instant,
};

impl Session {
    #[expect(
        clippy::too_many_lines,
        reason = "atomic turn admission and worker ownership stay adjacent"
    )]
    pub(crate) fn start_turn(self: &Arc<Self>) {
        let mut owner = lock(&self.inner);
        if owner.cancel.is_some()
            || owner.state.turn.is_some()
            || owner.state.closed
            || owner.stopping
            || owner.saving
            || owner.broken.is_some()
            || (owner.state.queue.is_empty() && !Self::has_delegation_result(&owner))
            || owner.state.view.compaction_paused.is_some()
        {
            return;
        }
        let id = new_id();
        if let Err(error) = self.append(
            &mut owner,
            "turn.start",
            "turn_start",
            json!({"id":id}),
            false,
        ) {
            let _ = self.discard_pending(&mut owner, &format!("no turn could start: {error}"));
            return;
        }
        let voice_context = owner.state.voice_context();
        if !voice_context.is_empty()
            && let Err(error) = self.append(
                &mut owner,
                "message",
                "message",
                json!({"role":"user","voice":true,"text":voice_context}),
                false,
            )
        {
            let _ = self.end_turn(
                &mut owner,
                Usage::default(),
                Some(&error.to_string()),
                false,
            );
            return;
        }
        if let Some(input) = owner.state.queue.first().cloned()
            && let Err(error) = self.deliver(&mut owner, &input)
        {
            let _ = self.end_turn(
                &mut owner,
                Usage::default(),
                Some(&error.to_string()),
                false,
            );
            return;
        }
        if let Err(error) = self.deliver_delegations(&mut owner) {
            let _ = self.end_turn(
                &mut owner,
                Usage::default(),
                Some(&error.to_string()),
                false,
            );
            return;
        }
        let settings: Settings =
            match serde_json::from_value(owner.state.session["settings"].clone()) {
                Ok(settings) => settings,
                Err(error) => {
                    let _ = self.end_turn(
                        &mut owner,
                        Usage::default(),
                        Some(&error.to_string()),
                        false,
                    );
                    return;
                }
            };
        let cancel = Arc::new(AtomicBool::new(false));
        owner.cancel = Some(cancel.clone());
        drop(owner);
        let session = self.clone();
        thread::spawn(move || {
            let _completion = WorkerCompletion {
                session: session.clone(),
                cancel: cancel.clone(),
            };
            let outcome = catch_unwind(AssertUnwindSafe(|| session.run_loop(&settings, &cancel)));
            let (usage, error) = match outcome {
                Ok(result) => result,
                Err(_) => (
                    Usage::default(),
                    Some("internal error: session runtime panicked".into()),
                ),
            };
            let mut owner = lock(&session.inner);
            if owner.state.turn.as_deref() == Some(id.as_str()) && owner.broken.is_none() {
                let interrupted = cancel.load(Ordering::Acquire);
                let _ = session.end_turn(&mut owner, usage, error.as_deref(), interrupted);
            }
            drop(owner);
            if catch_unwind(AssertUnwindSafe(|| session.after_turn(&cancel))).is_err() {
                let mut owner = lock(&session.inner);
                owner.auditing = false;
                let _ = session.pause_goal_after_panic(&mut owner);
            }
            let mut owner = lock(&session.inner);
            owner.cancel = None;
            session.changed.notify_all();
            drop(owner);
            session.start_turn();
        });
    }
    fn deliver(&self, owner: &mut Inner, input: &Input) -> Result<()> {
        self.append(owner,"message","message",json!({"role":"user","text":input.text,"input":input.id,"attachments":input.attachments}),false)
    }
    fn steer(&self) -> Result<bool> {
        let mut owner = lock(&self.inner);
        let inputs: Vec<_> = owner
            .state
            .queue
            .iter()
            .filter(|i| i.mode == "steer")
            .cloned()
            .collect();
        for input in &inputs {
            self.deliver(&mut owner, input)?;
        }
        let delivered = self.deliver_delegations(&mut owner)?;
        Ok(!inputs.is_empty() || delivered)
    }
    fn pending_steer(&self) -> bool {
        lock(&self.inner)
            .state
            .queue
            .iter()
            .any(|i| i.mode == "steer")
    }
    fn toolset(self: &Arc<Self>) -> Arc<ev_tools::ToolSet> {
        let (cwd, environment, id, skills) = {
            let owner = lock(&self.inner);
            (
                PathBuf::from(text(&owner.state.session, "cwd")),
                owner.environment.clone(),
                text(&owner.state.session, "id").to_owned(),
                serde_json::from_value::<Vec<ev_protocol::Skill>>(
                    owner.state.session["skills"].clone(),
                )
                .unwrap_or_default(),
            )
        };
        self.tools
            .get_or_init(|| {
                let weak = Arc::downgrade(self);
                let blobs: ev_tools::integrations::BlobStore = Arc::new(move |bytes| {
                    let session = weak
                        .upgrade()
                        .ok_or_else(|| ev_tools::ToolError("session closed".into()))?;
                    let mut description = session
                        .put_blob(bytes)
                        .map_err(|e| ev_tools::ToolError(e.to_string()))?;
                    description["name"] = json!("");
                    serde_json::from_value(description).map_err(Into::into)
                });
                let browser = ev_tools::integrations::BrowserTools::new(
                    ev_browser::Config {
                        directory: cwd.clone(),
                        environment: environment.clone(),
                    },
                    blobs.clone(),
                );
                let computer = ev_tools::integrations::ComputerTools::new(&id, blobs);
                let mcp = ev_tools::integrations::McpTools::new(
                    ev_mcp::Config {
                        profile_dir: self.config.config_directory.clone(),
                        workspace: cwd.clone(),
                    },
                    self.config.provider.environment.clone(),
                );
                let factory = self.config.provider.clone();
                let budget = self.config.audit_budget.clone();
                let credentials = factory.clone();
                let decide: ev_tools::decisions::Decider = Arc::new(move |request, cancel| {
                    let store = ev_provider::config::Store::new(
                        factory.home.clone(),
                        factory.codex_home.clone(),
                        factory.environment.clone(),
                    );
                    let (_, assignment) = store
                        .resolve("decisions")
                        .map_err(|e| ev_tools::ToolError(e.to_string()))?;
                    if !budget.claim(assignment.budget) {
                        return Err(ev_tools::ToolError(
                            "the hourly Decisions budget is exhausted".into(),
                        ));
                    }
                    let value = ev_provider::audit::decide(
                        &factory,
                        &json!(request.state),
                        &request.service_questions(),
                        cancel,
                    )
                    .map_err(|e| ev_tools::ToolError(e.to_string()))?;
                    ev_tools::decisions::Response::parse(value, request)
                });
                let mut tools = ev_tools::ToolSet::new(cwd, environment)
                    .with_skills(skills)
                    .with_extension(Arc::new(browser))
                    .with_extension(Arc::new(computer))
                    .with_extension(Arc::new(mcp))
                    .with_extension(Arc::new(DecisionGate {
                        factory: credentials,
                        inner: ev_tools::decisions::DecisionTools::new(decide),
                    }));
                if let Some(factory) = &self.config.tool_extensions {
                    for extension in factory(self) {
                        tools = tools.with_extension(extension);
                    }
                }
                Arc::new(tools)
            })
            .clone()
    }
    fn request(self: &Arc<Self>, settings: &Settings, tools: &ev_tools::ToolSet) -> Request {
        let (session, messages, planning) = {
            let owner = lock(&self.inner);
            (
                owner.state.session.clone(),
                owner
                    .state
                    .conversation(&settings.provider, &settings.model),
                owner
                    .state
                    .view
                    .planning
                    .as_ref()
                    .is_some_and(|p| p.enabled),
            )
        };
        let mut instructions = crate::prompts::compose(&session);
        if session["aside"].is_object() {
            instructions.push_str("\n\n");
            instructions.push_str(text(&session["aside"], "policy"));
        }
        if planning {
            instructions.push_str("\nPlanning mode is on. Research the request and ask focused questions. Do not implement the proposed work. Maintain the plan file using ordinary tools. Existing permissions still apply.");
        }
        let mut specs = if session["aside"].is_object() {
            Vec::new()
        } else {
            tools.specs()
        };
        if !session["aside"].is_object() && !session["parent"].is_object() {
            specs.push(question_spec());
            specs.push(crate::delegation::subagent_spec());
        }
        if !session["aside"].is_object() && self.config.memory.is_some() {
            specs.push(memory_spec());
        }
        let weak = Arc::downgrade(self);
        Request {
            session: text(&session, "id").into(),
            cache_key: if text(&session, "cache_key").is_empty() {
                text(&session, "id").into()
            } else {
                text(&session, "cache_key").into()
            },
            instructions,
            messages,
            tools: specs,
            blobs: Some(Arc::new(move |reference: &str| {
                weak.upgrade()
                    .ok_or_else(|| ev_provider::Error::Protocol("session closed".into()))?
                    .blob(reference)
                    .map_err(|e| ev_provider::Error::Protocol(e.to_string()))
            })),
            single_attempt: false,
            max_output_tokens: None,
        }
    }
    #[expect(
        clippy::too_many_lines,
        reason = "the provider loop keeps cancellation, accounting and persistence in one ordered flow"
    )]
    fn run_loop(
        self: &Arc<Self>,
        settings: &Settings,
        cancel: &AtomicBool,
    ) -> (Usage, Option<String>) {
        if let Err(error) = self.verify_workspace() {
            return (Usage::default(), Some(error.to_string()));
        }
        if self.config.runtime.is_none() {
            let factory = &self.config.provider;
            let store = ev_provider::config::Store::new(
                factory.home.clone(),
                factory.codex_home.clone(),
                factory.environment.clone(),
            );
            if let Ok(connection) = store.connection(if settings.provider.is_empty() {
                "codex"
            } else {
                &settings.provider
            }) && connection.adapter == "claude"
            {
                if let Err(error) = store.session_enabled(&connection) {
                    return (Usage::default(), Some(error.to_string()));
                }
                return self.run_claude(settings, cancel);
            }
        }
        let provider = match self.config.runtime.as_ref().map_or_else(
            || {
                self.config
                    .provider
                    .provider(&settings.provider, &settings.model, &settings.effort)
            },
            |factory| factory.provider(settings),
        ) {
            Ok(provider) => provider,
            Err(error) => return (Usage::default(), Some(error.to_string())),
        };
        let tools = self.toolset();
        tools.begin_turn();
        let _resources = ToolTurn(tools.clone());
        let factory = &self.config.provider;
        let adapter = ev_provider::config::Store::new(
            factory.home.clone(),
            factory.codex_home.clone(),
            factory.environment.clone(),
        )
        .connection(if settings.provider.is_empty() {
            "codex"
        } else {
            &settings.provider
        })
        .map_or_else(|_| settings.provider.clone(), |c| c.adapter);
        let (window, requested_threshold) = ev_provider::catalog::budget(
            &factory.home,
            &settings.provider,
            &adapter,
            provider.model(),
        );
        let threshold = if requested_threshold > 0 {
            requested_threshold
        } else {
            window.saturating_sub(8192.min(window / 4)) * 80 / 100
        };
        let mut usage = Usage::default();
        let mut empty = 0;
        let mut commentary = 0;
        let mut failed_compaction = false;
        loop {
            if cancel.load(Ordering::Acquire) {
                return (usage, None);
            }
            if let Err(error) = self.steer() {
                return (usage, Some(error.to_string()));
            }
            if let Err(error) = self.recall("", false) {
                return (usage, Some(error.to_string()));
            }
            let mut request = self.request(settings, &tools);
            if threshold > 0
                && estimate(provider.as_ref(), &request) >= threshold
                && request.messages.len() > 4
            {
                if let Err(error) = self.compact(provider.as_ref(), &request, &mut usage, cancel) {
                    return (usage, Some(format!("compaction failed: {error}")));
                }
                if let Err(error) = self.recall("", true) {
                    return (usage, Some(error.to_string()));
                }
                request = self.request(settings, &tools);
            }
            {
                let mut owner = lock(&self.inner);
                if owner.state.view.prompt.is_none() {
                    let turn = owner.state.turn.clone().unwrap_or_default();
                    let _ = self.append(
                        &mut owner,
                        "prompt",
                        "prompt",
                        json!({"instructions":request.instructions,"scope":"system","turn":turn}),
                        false,
                    );
                }
            }
            self.activity(&format!("waiting for {}", provider.model()));
            let start = Instant::now();
            let response =
                provider.complete(&request, cancel, &mut |progress| self.progress(progress));
            if let Err(error) = &response {
                usage.add(error.usage());
            }
            let response = match response {
                Ok(response) => response,
                Err(error)
                    if matches!(error.cause(), ev_provider::Error::ContextLimit(_))
                        && !failed_compaction =>
                {
                    match self.compact(provider.as_ref(), &request, &mut usage, cancel) {
                        Ok(()) => {
                            failed_compaction = true;
                            continue;
                        }
                        Err(compact) => {
                            return (
                                usage,
                                Some(format!(
                                    "compaction failed: {compact}; original request: {error}"
                                )),
                            );
                        }
                    }
                }
                Err(error) if matches!(error.cause(), ev_provider::Error::Cancelled) => {
                    return (usage, None);
                }
                Err(error) => return (usage, Some(error.to_string())),
            };
            failed_compaction = false;
            usage.add(response.usage);
            let message = response.message;
            if message.text.is_empty() && message.tool_calls.is_empty() {
                empty += 1;
                if empty > 2 {
                    return (usage, Some("the model returned empty responses".into()));
                }
                continue;
            }
            empty = 0;
            let mut recorded = serde_json::to_value(&message).expect("model message serializes");
            recorded["call"] = json!({"start":chrono::Utc::now().checked_sub_signed(chrono::Duration::from_std(start.elapsed()).unwrap_or_default()),"duration_ms":start.elapsed().as_millis(),"usage":response.usage,"model":provider.model()});
            if let Err(error) = self.record(recorded) {
                return (usage, Some(error.to_string()));
            }
            if !message.tool_calls.is_empty() {
                commentary = 0;
                if let Err(error) = self.calls(&tools, &message.tool_calls, settings, cancel) {
                    return (usage, Some(error.to_string()));
                }
                continue;
            }
            if message.phase == "commentary" && commentary < 3 {
                commentary += 1;
                continue;
            }
            if self.steer().unwrap_or(false) {
                continue;
            }
            return (usage, None);
        }
    }
    fn compact(
        &self,
        provider: &dyn Provider,
        request: &Request,
        usage: &mut Usage,
        cancel: &AtomicBool,
    ) -> Result<()> {
        if request.messages.len() < 4 {
            return Err(SessionError::conflict(
                "the conversation is too long to compact further",
            ));
        }
        self.activity("compacting");
        let suffix_start = keep_boundary(&request.messages, 2);
        if suffix_start == 0 {
            return Err(SessionError::conflict(
                "the latest tool exchange is too large to compact safely",
            ));
        }
        let keep = request.messages.len() - suffix_start;
        let mut prefix = request.clone();
        prefix.messages.truncate(prefix.messages.len() - keep);
        let response = match provider.compact(&prefix, cancel) {
            Ok(response) => response,
            Err(error) if matches!(error.cause(), ev_provider::Error::Cancelled) => {
                usage.add(error.usage());
                return Err(SessionError::conflict("compaction cancelled"));
            }
            Err(error) => {
                usage.add(error.usage());
                let transcript = serde_json::to_string(&prefix.messages)?;
                let summary=Request {session:request.session.clone(),instructions:"Summarize this coding conversation for continuation. Preserve requests, constraints, exact paths, decisions, errors, completed work, and next actions. Answer with the summary only.".into(),messages:vec![Message {role:"user".into(),text:ev_tools::cap_at(&transcript,512<<10),..Default::default()}],single_attempt:true,..Request::default()};
                provider
                    .complete(&summary, cancel, &mut |_| {})
                    .map_err(|e| {
                        usage.add(e.usage());
                        SessionError::new("unavailable", e.to_string())
                    })?
            }
        };
        usage.add(response.usage);
        if response.message.replay.is_none() && response.message.text.trim().is_empty() {
            return Err(SessionError::new(
                "unavailable",
                "compaction returned an empty checkpoint",
            ));
        }
        let mut owner = lock(&self.inner);
        let start = owner.state.messages.len().saturating_sub(keep);
        self.append(
            &mut owner,
            "compact",
            "compact",
            json!({"start":start,"summary":response.message.text,"replay":response.message.replay}),
            false,
        )
    }
    fn calls(
        self: &Arc<Self>,
        tools: &Arc<ev_tools::ToolSet>,
        calls: &[ToolCall],
        settings: &Settings,
        cancel: &AtomicBool,
    ) -> Result<()> {
        let mut first = 0;
        while first < calls.len() {
            if cancel.load(Ordering::Acquire) {
                return Ok(());
            }
            self.verify_workspace()?;
            if self.pending_steer() {
                for call in &calls[first..] {
                    self.record(json!({"role":"tool","tool_call_id":call.id,"text":"skipped because new steering input arrived before this call ran","skipped":true,"failed":true}))?;
                }
                return Ok(());
            }
            let mut end = first;
            let mut resources = BTreeSet::new();
            while end < calls.len() && end - first < 4 {
                match tools.read_policy(&calls[end]) {
                    ev_tools::ReadPolicy::Independent => end += 1,
                    ev_tools::ReadPolicy::Resource(resource)
                        if resources.insert(resource.clone()) =>
                    {
                        end += 1;
                    }
                    _ => break,
                }
            }
            if end > first {
                let results = thread::scope(|scope| {
                    let handles: Vec<_> = calls[first..end]
                        .iter()
                        .map(|call| scope.spawn(move || tools.execute(call, cancel)))
                        .collect();
                    handles
                        .into_iter()
                        .map(|handle| {
                            handle.join().unwrap_or_else(|_| {
                                ev_tools::ToolResult::failure("internal tool panic")
                            })
                        })
                        .collect::<Vec<_>>()
                });
                // output consumption can finish while cancellation arrives; retain every observation.
                for (call, result) in calls[first..end].iter().zip(results) {
                    self.record_tool(call, result)?;
                }
                first = end;
                continue;
            }
            let call = &calls[first];
            self.verify_workspace()?;
            let result = if call.name == "ask" {
                self.ask(call, cancel)?
            } else if call.name == "memory" {
                self.memory_tool(call)
            } else if call.name == "subagent" {
                self.subagent(call, cancel)
            } else {
                match tools.effect(call) {
                    Err(error) => ev_tools::ToolResult::failure(error),
                    Ok(effect) => {
                        let allowed = effect.is_none()
                            || settings.permissions == "full-access"
                            || self.approve(call, effect.as_deref().unwrap_or_default(), cancel)?;
                        if allowed {
                            tools.execute(call, cancel)
                        } else {
                            ev_tools::ToolResult::failure("the user declined this action")
                        }
                    }
                }
            };
            self.record_tool(call, result)?;
            first += 1;
        }
        Ok(())
    }
    fn record_tool(&self, call: &ToolCall, result: ev_tools::ToolResult) -> Result<()> {
        let ev_tools::ToolResult {
            text,
            failed,
            facts,
            attachments,
        } = result;
        self.record(json!({"role":"tool","tool_call_id":call.id,"text":Value::String(text),"failed":failed,"facts":facts,"attachments":attachments}))
    }
    pub fn record(&self, message: Value) -> Result<()> {
        let mut owner = lock(&self.inner);
        let assistant = text(&message, "role") == "assistant";
        self.append(&mut owner, "message", "message", message, false)?;
        if assistant {
            owner.partial.clear();
        }
        Ok(())
    }
    fn approve(&self, call: &ToolCall, effect: &str, cancel: &AtomicBool) -> Result<bool> {
        let mut owner = lock(&self.inner);
        owner.decision = None;
        self.append(
            &mut owner,
            "approval",
            "approval",
            json!({"id":new_id(),"call_id":call.id,"tool":call.name,"effect":effect}),
            false,
        )?;
        while owner.decision.is_none() && !cancel.load(Ordering::Acquire) && owner.broken.is_none()
        {
            owner = self
                .changed
                .wait_timeout(owner, Duration::from_millis(100))
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .0;
        }
        Ok(owner.decision.take().unwrap_or(false))
    }
    fn ask(&self, call: &ToolCall, cancel: &AtomicBool) -> Result<ev_tools::ToolResult> {
        let questions = call.arguments["questions"]
            .as_array()
            .ok_or_else(|| SessionError::invalid("ask needs questions"))?;
        if questions.is_empty() || questions.len() > 3 {
            return Ok(ev_tools::ToolResult::failure(
                "ask needs one to three questions",
            ));
        }
        let typed: Vec<ev_protocol::Query> = serde_json::from_value(json!(questions))?;
        if typed.iter().any(|query| {
            query.question.trim().is_empty()
                || query.question.len() > 4000
                || query.options.len() > 10
                || query
                    .options
                    .iter()
                    .any(|option| option.title.trim().is_empty())
        }) {
            return Ok(ev_tools::ToolResult::failure(
                "each question needs nonempty text, at most 4000 bytes and at most10 named options",
            ));
        }
        let mut owner = lock(&self.inner);
        owner.answer = None;
        self.append(
            &mut owner,
            "question",
            "question",
            json!({"id":new_id(),"call_id":call.id,"questions":questions}),
            false,
        )?;
        while owner.answer.is_none() && !cancel.load(Ordering::Acquire) && owner.broken.is_none() {
            owner = self
                .changed
                .wait_timeout(owner, Duration::from_millis(100))
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .0;
        }
        match owner.answer.take() {
            Some(answer) => Ok(ev_tools::ToolResult::text(serde_json::to_string(&answer)?)),
            None => Ok(ev_tools::ToolResult::failure(
                "question interrupted before an answer arrived",
            )),
        }
    }
    fn progress(&self, progress: Progress) {
        match progress {
            Progress::Thinking => self.activity("thinking"),
            Progress::Text(delta) => {
                let mut owner = lock(&self.inner);
                let offset = owner.partial.len();
                owner.partial.push_str(&delta);
                let turn = owner.state.turn.clone().unwrap_or_default();
                self.broadcast(
                    &mut owner,
                    frame(
                        "text",
                        "text",
                        json!({"turn":turn,"offset":offset,"delta":delta}),
                    ),
                );
            }
        }
    }
    fn activity(&self, activity: &str) {
        let mut owner = lock(&self.inner);
        owner.activity = activity.into();
        self.broadcast(
            &mut owner,
            frame("status", "status", json!({"activity":activity})),
        );
    }
    pub(crate) fn end_turn(
        &self,
        owner: &mut Inner,
        usage: Usage,
        error: Option<&str>,
        interrupted: bool,
    ) -> Result<()> {
        let Some(id) = owner.state.turn.clone() else {
            return Ok(());
        };
        for call in owner.state.open_calls() {
            let mut result_text: String = if interrupted {
                "the turn was interrupted before a result was recorded; the outcome is unknown, check the state".into()
            } else {
                "the turn ended before a result was recorded; the outcome is unknown, check the state".into()
            };
            if call.name == "subagent" {
                result_text = format!(
                    "the turn was interrupted before a result was recorded; subagent {} may still run; call subagent with the same session to wait for it",
                    text(&call.arguments, "session")
                );
            }
            self.append(
                owner,
                "message",
                "message",
                json!({"role":"tool","tool_call_id":call.id,"text":result_text,"failed":true}),
                true,
            )?;
        }
        if !owner.partial.is_empty() {
            let partial = std::mem::take(&mut owner.partial);
            self.append(owner,"message","message",json!({"role":"assistant","text":ev_tools::cap_at(&partial,64<<10),"interrupted":true}),true)?;
        }
        if let Some(approval) = owner
            .state
            .approval
            .clone()
            .filter(|approval| text(approval, "delegation").is_empty())
        {
            self.append(owner,"decision","decision",json!({"approval":approval["id"],"approved":false,"reason":"the turn ended before a decision"}),true)?;
        }
        if let Some(question) = owner.state.question.clone() {
            self.append(
                owner,
                "answer",
                "answer",
                json!({"question":question["id"],"reason":"the turn ended before an answer"}),
                true,
            )?;
        }
        let status = if interrupted {
            "interrupted"
        } else if error.is_some() {
            "error"
        } else {
            "done"
        };
        owner.activity.clear();
        if interrupted && owner.state.view.delegations.iter().any(|d| !d.paused) {
            self.append(
                owner,
                "delegation",
                "delegation",
                json!({"action":"pause"}),
                true,
            )?;
        }
        self.append(
            owner,
            "turn.end",
            "turn_end",
            json!({"id":id,"status":status,"error":error.unwrap_or(""),"usage":usage}),
            true,
        )?;
        self.finish_aside(owner)
    }
}
fn question_spec() -> ToolSpec {
    ToolSpec {name:"ask".into(),description:"Ask the user one to three focused questions and wait. Options are suggestions; the user can always enter free text.".into(),parameters:json!({"type":"object","properties":{"questions":{"type":"array","minItems":1,"maxItems":3,"items":{"type":"object","properties":{"question":{"type":"string"},"hint":{"type":"string"},"multiple":{"type":"boolean"},"options":{"type":"array","items":{"type":"object","properties":{"title":{"type":"string"},"description":{"type":"string"},"recommended":{"type":"boolean"}},"required":["title"]}}},"required":["question"]}}},"required":["questions"]})}
}

fn memory_spec() -> ToolSpec {
    ToolSpec {name:"memory".into(),description:"Keep short durable facts at session, project, or machine scope. Search existing facts first; update duplicates, forget disproven facts. Never store secrets or temporary task progress.".into(),parameters:json!({"type":"object","properties":{"action":{"type":"string","enum":["add","update","forget","search"]},"level":{"type":"string","enum":["session","project","machine"]},"id":{"type":"string"},"text":{"type":"string"},"query":{"type":"string"},"tags":{"type":"array","items":{"type":"string"}}},"required":["action"]})}
}

struct ToolTurn(Arc<ev_tools::ToolSet>);
impl Drop for ToolTurn {
    fn drop(&mut self) {
        self.0.end_turn();
    }
}
fn estimate(provider: &dyn Provider, request: &Request) -> usize {
    request.instructions.len() / 3
        + request
            .tools
            .iter()
            .map(|t| t.description.len() + t.parameters.to_string().len())
            .sum::<usize>()
            / 3
        + request
            .messages
            .iter()
            .map(|m| {
                m.text.len() / 3
                    + m.tool_calls
                        .iter()
                        .map(|c| c.arguments.to_string().len() / 3 + 20)
                        .sum::<usize>()
                    + provider.replay_size(m) / 3
                    + m.attachments.len() * 1024
                    + 4
            })
            .sum::<usize>()
}
struct ClaudeHost<'a> {
    session: &'a Session,
    settings: &'a Settings,
}
impl ev_provider::claude::Host for ClaudeHost<'_> {
    fn progress(&mut self, progress: Progress) {
        self.session.progress(progress);
    }
    fn activity(&mut self, text: &str) {
        self.session.activity(text);
    }
    fn record(
        &mut self,
        message: Message,
        failed: bool,
    ) -> std::result::Result<(), ev_provider::Error> {
        let mut value = serde_json::to_value(message)?;
        value["failed"] = json!(failed);
        self.session
            .record(value)
            .map_err(|e| ev_provider::Error::Protocol(e.to_string()))
    }
    fn approve(
        &mut self,
        call: &ToolCall,
        cancel: &AtomicBool,
    ) -> std::result::Result<bool, ev_provider::Error> {
        if self.settings.permissions == "full-access" {
            return Ok(true);
        }
        self.session
            .approve(call, &format!("run Claude tool {}", call.name), cancel)
            .map_err(|e| ev_provider::Error::Protocol(e.to_string()))
    }
}
impl Session {
    fn run_claude(
        self: &Arc<Self>,
        settings: &Settings,
        cancel: &AtomicBool,
    ) -> (Usage, Option<String>) {
        let tools = self.toolset();
        let mut request = self.request(settings, &tools);
        request.tools.clear();
        let (cwd, environment) = {
            let owner = lock(&self.inner);
            (
                PathBuf::from(text(&owner.state.session, "cwd")),
                owner.environment.clone(),
            )
        };
        let mut host = ClaudeHost {
            session: self,
            settings,
        };
        let runtime = ev_provider::claude::Claude {
            model: settings.model.clone(),
            ..Default::default()
        };
        match runtime.run(&request, &cwd, &environment, cancel, &mut host) {
            Ok(usage) => (usage, None),
            Err(ev_provider::Error::Cancelled) => (Usage::default(), None),
            Err(error) => (Usage::default(), Some(error.to_string())),
        }
    }
}

struct WorkerCompletion {
    session: Arc<Session>,
    cancel: Arc<AtomicBool>,
}
impl Drop for WorkerCompletion {
    fn drop(&mut self) {
        let mut owner = lock(&self.session.inner);
        if owner
            .cancel
            .as_ref()
            .is_some_and(|current| Arc::ptr_eq(current, &self.cancel))
        {
            owner.cancel = None;
            owner.auditing = false;
            self.session.changed.notify_all();
        }
    }
}
fn keep_boundary(messages: &[Message], minimum: usize) -> usize {
    let mut start = messages.len().saturating_sub(minimum);
    loop {
        let mut expanded = start;
        for result in messages[start..]
            .iter()
            .filter(|message| message.role == "tool")
        {
            if let Some(index) = messages[..start].iter().rposition(|message| {
                message
                    .tool_calls
                    .iter()
                    .any(|call| call.id == result.tool_call_id)
            }) {
                expanded = expanded.min(index);
            }
        }
        if expanded == start {
            return start;
        }
        start = expanded;
    }
}

struct DecisionGate {
    factory: Arc<ev_provider::Factory>,
    inner: ev_tools::decisions::DecisionTools,
}
impl ev_tools::ToolExtension for DecisionGate {
    fn specs(&self) -> Vec<ToolSpec> {
        if ev_provider::audit::availability(&self.factory) {
            ev_tools::ToolExtension::specs(&self.inner)
        } else {
            Vec::new()
        }
    }
    fn effect(&self, call: &ToolCall) -> Option<ev_tools::Result<Option<String>>> {
        ev_tools::ToolExtension::effect(&self.inner, call)
    }
    fn execute(&self, call: &ToolCall, cancel: &AtomicBool) -> Option<ev_tools::ToolResult> {
        ev_tools::ToolExtension::execute(&self.inner, call, cancel)
    }
}

#[cfg(test)]
mod compaction_tests {
    use super::*;
    #[test]
    fn suffix_keeps_the_assistant_that_issued_each_tool_call() {
        let messages = vec![
            Message {
                role: "user".into(),
                text: "old".into(),
                ..Default::default()
            },
            Message {
                role: "assistant".into(),
                text: "old answer".into(),
                ..Default::default()
            },
            Message {
                role: "assistant".into(),
                tool_calls: vec![
                    ToolCall {
                        id: "one".into(),
                        ..Default::default()
                    },
                    ToolCall {
                        id: "two".into(),
                        ..Default::default()
                    },
                ],
                ..Default::default()
            },
            Message {
                role: "tool".into(),
                tool_call_id: "one".into(),
                text: "first".into(),
                ..Default::default()
            },
            Message {
                role: "tool".into(),
                tool_call_id: "two".into(),
                text: "second".into(),
                ..Default::default()
            },
        ];
        assert_eq!(keep_boundary(&messages, 2), 2);
    }
}
