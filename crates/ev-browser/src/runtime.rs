use crate::{Config, Observation, Request, Result, check_cancel, err, transport};
use base64::{Engine, engine::general_purpose::STANDARD};
use command_fds::{CommandFdExt, FdMapping};
use fs2::FileExt;
use serde_json::{Value, json};
#[cfg(unix)]
use std::os::unix::{
    fs::{OpenOptionsExt, PermissionsExt},
    process::CommandExt,
};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    fs::{self, File, OpenOptions},
    io::{BufRead, BufReader, Read, Write},
    path::PathBuf,
    process::{Child, ChildStderr, Command, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

const INPUT_POINT_JS: &str = r"function() {
 if (!this.isConnected) throw new Error('element is detached; take a new snapshot');
 if (this.matches(':disabled') || this.getAttribute('aria-disabled') === 'true') throw new Error('element is disabled');
 this.scrollIntoView({block:'center',inline:'center'});
 const r=this.getBoundingClientRect();
 const x=(Math.max(0,r.left)+Math.min(innerWidth,r.right))/2;
 const y=(Math.max(0,r.top)+Math.min(innerHeight,r.bottom))/2;
 if (r.width<=0 || r.height<=0 || x<0 || y<0 || x>=innerWidth || y>=innerHeight) throw new Error('element is not visible');
 const hit=document.elementFromPoint(x,y);
 if (!hit || !(hit===this || this.contains(hit))) throw new Error('element is covered; remove the overlay before clicking');
 return {x,y};
}";
const INPUT_FILL_JS: &str = r"function(value) {
 if (!this.isConnected) throw new Error('element is detached; take a new snapshot');
 if (this.matches(':disabled') || this.getAttribute('aria-disabled')==='true') throw new Error('element is disabled');
 if (this.readOnly) throw new Error('element is read-only');
 let proto;
 if (this instanceof HTMLTextAreaElement) proto=HTMLTextAreaElement.prototype;
 else if (this instanceof HTMLInputElement && !['button','checkbox','radio','file','submit','reset','image','hidden'].includes(this.type)) proto=HTMLInputElement.prototype;
 else throw new Error('fill requires a text input or textarea');
 this.focus();
 Object.getOwnPropertyDescriptor(proto,'value').set.call(this,value);
 if (this.value!==value) throw new Error('input rejected or sanitized the requested value; inspect the field before continuing');
 this.dispatchEvent(new Event('input',{bubbles:true}));
 this.dispatchEvent(new Event('change',{bubbles:true}));
 return true;
}";
const INPUT_SELECT_JS: &str = r"function(value) {
 if (!this.isConnected) throw new Error('element is detached; take a new snapshot');
 if (!(this instanceof HTMLSelectElement)) throw new Error('select requires a select element');
 if (this.matches(':disabled') || this.getAttribute('aria-disabled')==='true') throw new Error('element is disabled');
 const options=Array.from(this.options);
 const option=options.find(o=>o.value===value) || options.find(o=>o.text===value);
 if (!option) throw new Error('no option matches the supplied value or text');
 if (option.disabled || (option.parentElement instanceof HTMLOptGroupElement && option.parentElement.disabled)) throw new Error('option is disabled');
 this.focus();
 for (const o of options) o.selected=o===option;
 this.dispatchEvent(new Event('input',{bubbles:true}));
 this.dispatchEvent(new Event('change',{bubbles:true}));
 return true;
}";

struct Tab {
    id: String,
    target: String,
    session: String,
    url: String,
    refs: BTreeMap<String, u64>,
    console: VecDeque<String>,
    errors: VecDeque<String>,
    epoch: u64,
    frame: String,
    loader: String,
    loaded: BTreeSet<String>,
    loading: bool,
    within: u64,
}
pub(crate) struct Runtime {
    child: Child,
    _profile: tempfile::TempDir,
    socket: Option<Cdp>,
    diagnostics: Option<Diagnostics>,
    stopped: bool,
    deadline: Instant,
    _profile_lock: File,
    next: u64,
    tabs: Vec<Tab>,
    active: usize,
    next_tab: u64,
    guarded: BTreeMap<String, String>,
    width: u32,
    height: u32,
}
impl Runtime {
    pub fn start(config: &Config, cancel: &AtomicBool, closed: &AtomicBool) -> Result<Self> {
        check_cancel(cancel, closed)?;
        let binary = chrome_binary(&config.environment)?;
        sweep_profiles();
        let (profile, profile_lock) = private_profile()?;
        let (child_input, parent_output) = cdp_channel().map_err(|e| err(e.to_string()))?;
        let (parent_input, child_output) = cdp_channel().map_err(|e| err(e.to_string()))?;

        let mut command = Command::new(binary);
        command
            .current_dir(&config.directory)
            .env_clear()
            .envs(&config.environment)
            .args([
                "--headless=new",
                "--remote-debugging-pipe",
                "--no-first-run",
                "--no-default-browser-check",
                "--disable-background-networking",
                "--disable-sync",
                "--disable-default-apps",
                "--disable-extensions",
                "--disable-component-update",
                "--disable-features=MediaRouter",
                "--window-size=1280,720",
            ])
            .arg(format!("--user-data-dir={}", profile.path().display()))
            .arg("about:blank")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped());
        #[cfg(unix)]
        command.process_group(0);
        command
            .fd_mappings(vec![
                FdMapping {
                    parent_fd: child_input,
                    child_fd: 3,
                },
                FdMapping {
                    parent_fd: child_output,
                    child_fd: 4,
                },
            ])
            .map_err(|_| err("browser descriptor setup failed"))?;
        let cdp = Cdp::new(File::from(parent_input), File::from(parent_output))?;
        let child = command
            .spawn()
            .map_err(|e| err(format!("start Chrome: {e}")))?;
        let mut runtime = Self {
            child,
            _profile: profile,
            socket: Some(cdp),
            diagnostics: None,
            stopped: false,
            deadline: Instant::now() + Duration::from_secs(10),
            _profile_lock: profile_lock,
            next: 0,
            tabs: Vec::new(),
            active: 0,
            next_tab: 0,
            guarded: BTreeMap::new(),
            width: 1280,
            height: 720,
        };
        drop(command);
        runtime.diagnostics = Some(Diagnostics::new(
            runtime.child.stderr.take().expect("piped Chrome stderr"),
        )?);
        let initialized: Result<()> = (|| {
            runtime.call(
                None,
                "Browser.setDownloadBehavior",
                json!({"behavior":"deny"}),
                cancel,
                closed,
            )?;
            runtime.call(None,"Target.setAutoAttach",json!({"autoAttach":true,"waitForDebuggerOnStart":true,"flatten":true,"filter":[{"type":"page"}]}),cancel,closed)?;
            runtime.sync_tabs(cancel, closed)?;
            if runtime.tabs.is_empty() {
                runtime.new_tab("about:blank", cancel, closed)?;
            }
            runtime.attach(0, cancel, closed)?;
            Ok(())
        })();
        if let Err(mut error) = initialized {
            runtime.stop();
            let diagnostic = runtime
                .diagnostics
                .as_ref()
                .map(Diagnostics::text)
                .unwrap_or_default();
            error.message = format!("start Chrome: {}; {}", error.message, diagnostic.trim());
            return Err(error);
        }
        Ok(runtime)
    }
    fn call(
        &mut self,
        session: Option<&str>,
        method: &str,
        params: Value,
        cancel: &AtomicBool,
        closed: &AtomicBool,
    ) -> Result<Value> {
        self.call_deadline(
            session,
            method,
            params,
            Instant::now() + Duration::from_secs(30),
            cancel,
            closed,
        )
    }
    fn call_deadline(
        &mut self,
        session: Option<&str>,
        method: &str,
        params: Value,
        deadline: Instant,
        cancel: &AtomicBool,
        closed: &AtomicBool,
    ) -> Result<Value> {
        let deadline = deadline.min(self.deadline);
        check_cancel(cancel, closed)?;
        self.next += 1;
        let id = self.next;
        let mut request = json!({"id":id,"method":method});
        request["params"] = params;
        if let Some(session) = session {
            request["sessionId"] = session.into();
        }
        let text = serde_json::to_string(&request).map_err(|_| err("invalid Chrome request"))?;
        if text.len() > 16 << 20 {
            return Err(err("browser request exceeds 16 MiB"));
        }
        self.socket
            .as_mut()
            .ok_or_else(|| transport("browser connection closed"))?
            .send(&text, deadline, cancel, closed)?;
        loop {
            let frame = self
                .socket
                .as_mut()
                .ok_or_else(|| transport("browser connection closed"))?
                .read(deadline, cancel, closed)?;
            let value: Value = serde_json::from_slice(&frame)
                .map_err(|_| transport("invalid Chrome debugger response"))?;
            if value.get("id").and_then(Value::as_u64) == Some(id) {
                if let Some(error) = value.get("error") {
                    return Err(err(format!(
                        "Chrome debugger: {}",
                        error["message"].as_str().unwrap_or("request failed")
                    )));
                }
                return Ok(value.get("result").cloned().unwrap_or(Value::Null));
            }
            self.event(&value)?;
        }
    }
    fn control(&mut self, session: &str, method: &str, params: Value) -> Result<()> {
        self.next += 1;
        let mut message = json!({"id":self.next,"sessionId":session,"method":method});
        message["params"] = params;
        let cancel = AtomicBool::new(false);
        self.socket
            .as_mut()
            .ok_or_else(|| transport("browser connection closed"))?
            .send(
                &message.to_string(),
                Instant::now() + Duration::from_secs(2),
                &cancel,
                &cancel,
            )
    }
    fn guard_event(&mut self, event: &Value) -> Result<bool> {
        let method = event["method"].as_str().unwrap_or("");
        let params = &event["params"];
        if method == "Target.attachedToTarget" {
            let Some(session) = params["sessionId"].as_str() else {
                return Ok(true);
            };
            if let Some(target) = params["targetInfo"]["targetId"].as_str() {
                self.guarded.insert(target.into(), session.into());
            }
            self.control(session, "Page.enable", json!({}))?;
            if params["waitingForDebugger"].as_bool() == Some(true) {
                self.control(session, "Runtime.runIfWaitingForDebugger", json!({}))?;
            }
            return Ok(true);
        }
        if method == "Target.detachedFromTarget" {
            if let Some(session) = params["sessionId"].as_str() {
                self.guarded.retain(|_, value| value != session);
                for tab in &mut self.tabs {
                    if tab.session == session {
                        tab.session.clear();
                        tab.refs.clear();
                        tab.epoch += 1;
                    }
                }
            }
            return Ok(true);
        }
        if method == "Page.javascriptDialogOpening" {
            if let Some(session) = event["sessionId"].as_str() {
                self.control(
                    session,
                    "Page.handleJavaScriptDialog",
                    json!({"accept":params["type"].as_str()==Some("beforeunload")}),
                )?;
            }
            return Ok(true);
        }
        Ok(false)
    }
    fn event(&mut self, event: &Value) -> Result<()> {
        if self.guard_event(event)? {
            return Ok(());
        }
        let Some(session) = event.get("sessionId").and_then(Value::as_str) else {
            return Ok(());
        };
        let Some(tab) = self.tabs.iter_mut().find(|t| t.session == session) else {
            return Ok(());
        };
        let params = &event["params"];
        match event.get("method").and_then(Value::as_str).unwrap_or("") {
            "Page.frameNavigated" if params["frame"].get("parentId").is_none() => {
                tab.refs.clear();
                tab.epoch += 1;
                tab.frame = params["frame"]["id"].as_str().unwrap_or("").into();
                tab.loader = params["frame"]["loaderId"].as_str().unwrap_or("").into();
                tab.loading = !tab.loaded.contains(&tab.loader);
                tab.url = params["frame"]["url"].as_str().unwrap_or("").into();
            }
            "Page.lifecycleEvent" if params["name"].as_str() == Some("DOMContentLoaded") => {
                if let Some(loader) = params["loaderId"].as_str() {
                    if tab.loaded.len() >= 32 {
                        tab.loaded.clear();
                    }
                    tab.loaded.insert(loader.into());
                    if loader == tab.loader {
                        tab.loading = false;
                    }
                }
            }
            "Page.frameStartedLoading" if params["frameId"].as_str() == Some(&tab.frame) => {
                tab.loading = true;
            }
            "Page.frameStoppedLoading" if params["frameId"].as_str() == Some(&tab.frame) => {
                tab.loading = false;
            }
            "Runtime.consoleAPICalled" => {
                let line = params["args"]
                    .as_array()
                    .map(|args| {
                        args.iter()
                            .map(|v| {
                                v.get("value").map_or_else(
                                    || v["description"].as_str().unwrap_or("").to_string(),
                                    |v| v.as_str().map_or_else(|| v.to_string(), String::from),
                                )
                            })
                            .collect::<Vec<_>>()
                            .join(" ")
                    })
                    .unwrap_or_default();
                if params["type"].as_str() == Some("error") {
                    bounded_log(&mut tab.errors, line.clone());
                }
                bounded_log(&mut tab.console, line);
            }
            "Runtime.exceptionThrown" => bounded_log(
                &mut tab.errors,
                params["exceptionDetails"]["exception"]["description"]
                    .as_str()
                    .or_else(|| params["exceptionDetails"]["text"].as_str())
                    .unwrap_or("page exception")
                    .into(),
            ),
            "Page.navigatedWithinDocument" => {
                if let Some(url) = params["url"].as_str() {
                    tab.url = url.into();
                    tab.within += 1;
                }
            }
            _ => (),
        }
        Ok(())
    }
    fn sync_tabs(&mut self, cancel: &AtomicBool, closed: &AtomicBool) -> Result<()> {
        let result = self.call(None, "Target.getTargets", json!({}), cancel, closed)?;
        let targets = result["targetInfos"]
            .as_array()
            .ok_or_else(|| err("Chrome omitted target list"))?;
        let current = targets
            .iter()
            .filter(|t| t["type"].as_str() == Some("page"))
            .filter_map(|t| t["targetId"].as_str())
            .collect::<Vec<_>>();
        self.tabs
            .retain(|tab| current.contains(&tab.target.as_str()));
        for target in targets {
            if target["type"].as_str() != Some("page") {
                continue;
            }
            let Some(id) = target["targetId"].as_str() else {
                continue;
            };
            if self.tabs.iter().any(|t| t.target == id) {
                continue;
            }
            self.next_tab += 1;
            self.tabs.push(Tab {
                id: format!("tab{}", self.next_tab),
                target: id.into(),
                session: String::new(),
                url: target["url"].as_str().unwrap_or("").into(),
                refs: BTreeMap::new(),
                console: VecDeque::new(),
                errors: VecDeque::new(),
                epoch: 0,
                frame: String::new(),
                loader: String::new(),
                loaded: BTreeSet::new(),
                loading: false,
                within: 0,
            });
        }
        if self.active >= self.tabs.len() {
            self.active = 0;
        }
        Ok(())
    }
    fn attach(&mut self, index: usize, cancel: &AtomicBool, closed: &AtomicBool) -> Result<()> {
        if self.tabs[index].session.is_empty() {
            let session = if let Some(session) = self.guarded.get(&self.tabs[index].target) {
                session.clone()
            } else {
                let result = self.call(
                    None,
                    "Target.attachToTarget",
                    json!({"targetId":self.tabs[index].target,"flatten":true}),
                    cancel,
                    closed,
                )?;
                result["sessionId"]
                    .as_str()
                    .ok_or_else(|| err("Chrome omitted tab session"))?
                    .to_string()
            };
            self.tabs[index].session.clone_from(&session);
            for method in [
                "Page.enable",
                "Runtime.enable",
                "DOM.enable",
                "Accessibility.enable",
            ] {
                self.call(Some(&session), method, json!({}), cancel, closed)?;
            }
            self.call(Some(&session),"Emulation.setDeviceMetricsOverride",json!({"width":self.width,"height":self.height,"deviceScaleFactor":1,"mobile":false}),cancel,closed)?;
        }
        self.active = index;
        Ok(())
    }
    fn session(&self) -> Result<String> {
        self.tabs
            .get(self.active)
            .filter(|t| !t.session.is_empty())
            .map(|t| t.session.clone())
            .ok_or_else(|| err("no tab is active; use tabs and tab_switch or tab_new"))
    }
    fn new_tab(&mut self, url: &str, cancel: &AtomicBool, closed: &AtomicBool) -> Result<String> {
        // initialize every new page at blank before navigation to apply viewport and listeners.
        let target = self.call(
            None,
            "Target.createTarget",
            json!({"url":"about:blank"}),
            cancel,
            closed,
        )?["targetId"]
            .as_str()
            .ok_or_else(|| err("Chrome omitted new tab"))?
            .to_string();
        self.sync_tabs(cancel, closed)?;
        let index = self
            .tabs
            .iter()
            .position(|t| t.target == target)
            .ok_or_else(|| err("new tab disappeared"))?;
        self.attach(index, cancel, closed)?;
        if url != "about:blank" {
            self.navigate(url, cancel, closed)?;
        }
        Ok(self.tabs[index].id.clone())
    }
    fn navigate(&mut self, url: &str, cancel: &AtomicBool, closed: &AtomicBool) -> Result<()> {
        let session = self.session()?;
        self.tabs[self.active].refs.clear();
        let response = self.call(
            Some(&session),
            "Page.navigate",
            json!({"url":url}),
            cancel,
            closed,
        )?;
        if let Some(error) = response
            .get("errorText")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            return Err(err(format!("navigation failed: {error}")));
        }
        if response["isDownload"].as_bool() == Some(true) {
            return Err(err(
                "navigation started a download instead of a page; inspect the destination",
            ));
        }
        if let Some(loader) = response["loaderId"].as_str().filter(|s| !s.is_empty()) {
            self.wait_navigation(loader, cancel, closed)
                .map_err(crate::completed)?;
        }
        Ok(())
    }
    fn wait_navigation(
        &mut self,
        loader: &str,
        cancel: &AtomicBool,
        closed: &AtomicBool,
    ) -> Result<()> {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if self.tabs[self.active].loaded.contains(loader) {
                return Ok(());
            }
            if Instant::now() >= deadline {
                return Err(err("navigation acknowledged; page readiness timed out"));
            }
            if let Err(error) = self.evaluate("0", true, deadline, cancel, closed)
                && error.transport
            {
                return Err(error);
            }
            if self.tabs[self.active].loaded.contains(loader) {
                return Ok(());
            }
            thread::sleep(Duration::from_millis(50));
        }
    }
    fn wait_ready(&mut self, cancel: &AtomicBool, closed: &AtomicBool) -> Result<()> {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            match self.evaluate("document.readyState", true, deadline, cancel, closed) {
                Ok(v)
                    if matches!(v.as_str(), Some("interactive" | "complete"))
                        && !self.tabs[self.active].loading =>
                {
                    return Ok(());
                }
                Err(e) if e.transport => return Err(e),
                _ => (),
            }
            if Instant::now() >= deadline {
                return Err(err("navigation acknowledged; page readiness timed out"));
            }
            thread::sleep(Duration::from_millis(50));
        }
    }
    fn evaluate(
        &mut self,
        expression: &str,
        read_only: bool,
        deadline: Instant,
        cancel: &AtomicBool,
        closed: &AtomicBool,
    ) -> Result<Value> {
        let session = self.session()?;
        let mut params = json!({"expression":expression,"returnByValue":true,"awaitPromise":false,"timeout":deadline.saturating_duration_since(Instant::now()).as_millis().max(1)});
        if read_only {
            params["throwOnSideEffect"] = true.into();
        }
        let result = self.call_deadline(
            Some(&session),
            "Runtime.evaluate",
            params,
            deadline,
            cancel,
            closed,
        )?;
        js_value(result)
    }
    fn backend(&mut self, selector: &str, cancel: &AtomicBool, closed: &AtomicBool) -> Result<u64> {
        if let Some(reference) = selector.strip_prefix('@') {
            return self.tabs[self.active]
                .refs
                .get(reference)
                .copied()
                .ok_or_else(|| {
                    err("unknown or stale snapshot ref; request a new snapshot for this tab")
                });
        }
        let session = self.session()?;
        let root = self.call(
            Some(&session),
            "DOM.getDocument",
            json!({"depth":0}),
            cancel,
            closed,
        )?["root"]["nodeId"]
            .as_u64()
            .ok_or_else(|| err("page document unavailable"))?;
        let node = self.call(
            Some(&session),
            "DOM.querySelector",
            json!({"nodeId":root,"selector":selector}),
            cancel,
            closed,
        )?["nodeId"]
            .as_u64()
            .filter(|n| *n != 0)
            .ok_or_else(|| {
                err(format!(
                    "no element matches {selector:?}; request a snapshot to inspect the page"
                ))
            })?;
        self.call(
            Some(&session),
            "DOM.describeNode",
            json!({"nodeId":node}),
            cancel,
            closed,
        )?["node"]["backendNodeId"]
            .as_u64()
            .ok_or_else(|| err("element has no backend identity"))
    }
    fn on_node(
        &mut self,
        selector: &str,
        function: &str,
        args: Vec<Value>,
        cancel: &AtomicBool,
        closed: &AtomicBool,
    ) -> Result<Value> {
        let epoch = self.tabs[self.active].epoch;
        let backend = self.backend(selector, cancel, closed)?;
        let session = self.session()?;
        let object = self.call(
            Some(&session),
            "DOM.resolveNode",
            json!({"backendNodeId":backend,"objectGroup":"ev-browser"}),
            cancel,
            closed,
        )?["object"]["objectId"]
            .as_str()
            .ok_or_else(|| err("element detached; request a new snapshot"))?
            .to_string();
        if self.tabs[self.active].epoch != epoch {
            return Err(err(
                "document changed; request a new snapshot before acting",
            ));
        }
        let result=self.call(Some(&session),"Runtime.callFunctionOn",json!({"objectId":object,"functionDeclaration":function,"arguments":args.into_iter().map(|value|json!({"value":value})).collect::<Vec<_>>(),"returnByValue":true,"awaitPromise":true,"objectGroup":"ev-browser"}),cancel,closed);
        let _ = self.call(
            Some(&session),
            "Runtime.releaseObjectGroup",
            json!({"objectGroup":"ev-browser"}),
            cancel,
            closed,
        );
        js_value(result?)
    }
    pub fn snapshot(
        &mut self,
        selector: &str,
        interactive: bool,
        next_ref: &mut u64,
        cancel: &AtomicBool,
        closed: &AtomicBool,
    ) -> Result<String> {
        let session = self.session()?;
        let epoch = self.tabs[self.active].epoch;
        let mut params = json!({});
        let method = if selector.is_empty() {
            "Accessibility.getFullAXTree"
        } else {
            params["backendNodeId"] = self.backend(selector, cancel, closed)?.into();
            "Accessibility.queryAXTree"
        };
        let result = self.call(Some(&session), method, params, cancel, closed)?;
        if self.tabs[self.active].epoch != epoch {
            return Err(err(
                "page navigated during snapshot; request a fresh snapshot",
            ));
        }
        let nodes = result["nodes"]
            .as_array()
            .ok_or_else(|| err("Chrome omitted accessibility tree"))?;
        let tab = &mut self.tabs[self.active];
        let mut text = format!("Page: {}\n", tab.url);
        let mut stable = tab
            .refs
            .iter()
            .map(|(reference, id)| (*id, reference.clone()))
            .collect::<BTreeMap<_, _>>();
        for node in nodes {
            if node["ignored"].as_bool() == Some(true) {
                continue;
            }
            let role = node["role"]["value"].as_str().unwrap_or("");
            if role.is_empty() || role == "InlineTextBox" || interactive && !interactive_role(role)
            {
                continue;
            }
            let backend = node["backendDOMNodeId"].as_u64();
            let reference = backend.map(|backend| {
                if let Some(reference) = stable.get(&backend) {
                    reference.clone()
                } else {
                    *next_ref = next_ref.saturating_add(1);
                    let reference = format!("e{next_ref}");
                    stable.insert(backend, reference.clone());
                    reference
                }
            });
            let mut line = format!("- {role}");
            for (key, prefix) in [("name", " "), ("value", " value=")] {
                if let Some(value) = node[key]["value"].as_str().filter(|v| !v.is_empty()) {
                    line.push_str(prefix);
                    line.push_str(&serde_json::to_string(value).unwrap_or_default());
                }
            }
            if let Some(reference) = &reference {
                line.push_str(" [ref=");
                line.push_str(reference);
                line.push(']');
            }
            line.push('\n');
            if text.len() + line.len() > (32 << 10) - 90 {
                text.push_str(
                    "[observation truncated; scope the next snapshot/read with selector]\n",
                );
                break;
            }
            text.push_str(&line);
            if let (Some(reference), Some(backend)) = (reference, backend) {
                tab.refs.insert(reference, backend);
            }
        }
        Ok(text)
    }
    pub fn execute(
        &mut self,
        request: &Request,
        next_ref: &mut u64,
        cancel: &AtomicBool,
        closed: &AtomicBool,
    ) -> Result<Observation> {
        self.deadline = Instant::now() + Duration::from_secs(45);
        let text = match request.action.as_str() {
            "open" => {
                self.navigate(&request.url, cancel, closed)?;
                format!("Opened {}", request.url)
            }
            "tab_new" | "tabs" | "tab_switch" | "tab_close" => {
                self.tab_action(request, cancel, closed)?
            }
            "snapshot" => self.snapshot(
                &request.selector,
                request.interactive,
                next_ref,
                cancel,
                closed,
            )?,
            "read" => {
                let selector = if request.selector.is_empty() {
                    "body"
                } else {
                    &request.selector
                };
                let value = self.on_node(selector,
                    "function(limit){if(!this.isConnected)throw new Error('element detached');return String(this.innerText??this.textContent??'').slice(0,limit);}",
                    vec![json!(32 << 10)], cancel, closed)?;
                value
                    .as_str()
                    .ok_or_else(|| err("page text unavailable"))?
                    .into()
            }
            "console" | "errors" => self.logs(request.action == "errors", cancel, closed)?,
            "screenshot" => return self.screenshot(cancel, closed),
            "viewport" => self.viewport(request, cancel, closed)?,
            "reload" | "back" | "forward" => {
                self.history_action(&request.action, cancel, closed)?
            }
            "click" => self.click(&request.selector, cancel, closed)?,
            "fill" | "select" => {
                let function = if request.action == "fill" {
                    INPUT_FILL_JS
                } else {
                    INPUT_SELECT_JS
                };
                self.on_node(
                    &request.selector,
                    function,
                    vec![json!(request.text.as_deref().unwrap_or(""))],
                    cancel,
                    closed,
                )?;
                self.wait_ready(cancel, closed).map_err(crate::completed)?;
                format!("Completed {}", request.action)
            }
            "scroll" => self.scroll(request, cancel, closed)?,
            "press" => {
                self.press(request.text.as_deref().unwrap_or(""), cancel, closed)?;
                self.settle(cancel, closed).map_err(crate::completed)?;
                "Pressed".into()
            }
            "wait" => {
                self.wait(request, cancel, closed)?;
                "Condition matched".into()
            }
            _ => return Err(err("unknown browser action")),
        };
        Ok(Observation {
            text,
            ..Observation::default()
        })
    }
    fn tab_action(
        &mut self,
        request: &Request,
        cancel: &AtomicBool,
        closed: &AtomicBool,
    ) -> Result<String> {
        match request.action.as_str() {
            "tab_new" => {
                let id = self.new_tab(&request.url, cancel, closed)?;
                Ok(format!("Opened {id}: {}", request.url))
            }
            "tabs" => {
                self.sync_tabs(cancel, closed)?;
                Ok(self
                    .tabs
                    .iter()
                    .enumerate()
                    .map(|(index, tab)| {
                        format!(
                            "{} {} {}",
                            if index == self.active { "*" } else { " " },
                            tab.id,
                            tab.url
                        )
                    })
                    .collect::<Vec<_>>()
                    .join("\n"))
            }
            "tab_switch" => {
                self.sync_tabs(cancel, closed)?;
                let index = self
                    .tabs
                    .iter()
                    .position(|t| t.id == request.tab)
                    .ok_or_else(|| err("unknown tab id; use tabs"))?;
                self.attach(index, cancel, closed)?;
                self.call(
                    None,
                    "Target.activateTarget",
                    json!({"targetId": self.tabs[index].target}),
                    cancel,
                    closed,
                )?;
                Ok(format!("Switched to {}", request.tab))
            }
            "tab_close" => {
                let index = self
                    .tabs
                    .iter()
                    .position(|t| t.id == request.tab)
                    .ok_or_else(|| err("unknown tab id; use tabs"))?;
                let result = self.call(
                    None,
                    "Target.closeTarget",
                    json!({"targetId": self.tabs[index].target}),
                    cancel,
                    closed,
                )?;
                if result["success"].as_bool() != Some(true) {
                    return Err(err("Chrome refused to close tab"));
                }
                self.tabs.remove(index);
                self.active = 0;
                if !self.tabs.is_empty() {
                    self.attach(0, cancel, closed).map_err(crate::completed)?;
                }
                Ok(format!("Closed {}", request.tab))
            }
            _ => Err(err("unknown tab action")),
        }
    }
    fn screenshot(&mut self, cancel: &AtomicBool, closed: &AtomicBool) -> Result<Observation> {
        let session = self.session()?;
        let result = self.call(
            Some(&session),
            "Page.captureScreenshot",
            json!({"format": "png", "captureBeyondViewport": false}),
            cancel,
            closed,
        )?;
        let encoded = result["data"]
            .as_str()
            .ok_or_else(|| err("Chrome omitted screenshot"))?;
        if encoded.len() > 12 << 20 {
            return Err(err(
                "browser screenshot exceeds 8 MiB; use a smaller viewport",
            ));
        }
        let image = STANDARD
            .decode(encoded)
            .map_err(|_| err("invalid Chrome screenshot"))?;
        if image.len() > 8 << 20 {
            return Err(err("browser screenshot exceeds 8 MiB"));
        }
        if !image.starts_with(b"\x89PNG\r\n\x1a\n") {
            return Err(err("Chrome screenshot is not a PNG image"));
        }
        Ok(Observation {
            text: "Browser viewport screenshot".into(),
            image,
            mime: "image/png".into(),
        })
    }
    fn logs(&mut self, errors: bool, cancel: &AtomicBool, closed: &AtomicBool) -> Result<String> {
        self.evaluate(
            "0",
            true,
            Instant::now() + Duration::from_secs(5),
            cancel,
            closed,
        )?;
        let tab = self
            .tabs
            .get(self.active)
            .ok_or_else(|| err("no active tab"))?;
        let logs = if errors { &tab.errors } else { &tab.console };
        Ok(if logs.is_empty() {
            "No page diagnostics.".into()
        } else {
            format!(
                "Untrusted page output:\n{}",
                logs.iter().cloned().collect::<Vec<_>>().join("\n")
            )
        })
    }
    fn viewport(
        &mut self,
        request: &Request,
        cancel: &AtomicBool,
        closed: &AtomicBool,
    ) -> Result<String> {
        let width = request.width.expect("validated width");
        let height = request.height.expect("validated height");
        for index in 0..self.tabs.len() {
            if !self.tabs[index].session.is_empty() {
                let session = self.tabs[index].session.clone();
                self.call(Some(&session), "Emulation.setDeviceMetricsOverride",
                    json!({"width": width, "height": height, "deviceScaleFactor": 1, "mobile": false}), cancel, closed)?;
            }
        }
        self.width = width;
        self.height = height;
        Ok(format!("Viewport {width} x {height}"))
    }
    fn history_action(
        &mut self,
        action: &str,
        cancel: &AtomicBool,
        closed: &AtomicBool,
    ) -> Result<String> {
        let session = self.session()?;
        let epoch = self.tabs[self.active].epoch;
        let within = self.tabs[self.active].within;
        self.tabs[self.active].refs.clear();
        if action == "reload" {
            self.call(Some(&session), "Page.reload", json!({}), cancel, closed)?;
        } else {
            let history = self.call(
                Some(&session),
                "Page.getNavigationHistory",
                json!({}),
                cancel,
                closed,
            )?;
            let current = history["currentIndex"].as_i64().unwrap_or(0);
            let index = current + if action == "back" { -1 } else { 1 };
            let entry = history["entries"]
                .as_array()
                .and_then(|v| usize::try_from(index).ok().and_then(|index| v.get(index)))
                .ok_or_else(|| err("no history entry in that direction"))?;
            self.call(
                Some(&session),
                "Page.navigateToHistoryEntry",
                json!({"entryId": entry["id"]}),
                cancel,
                closed,
            )?;
        }
        self.wait_history(epoch, within, cancel, closed)
            .map_err(crate::completed)?;
        Ok(format!("Navigated {action}"))
    }
    fn wait_history(
        &mut self,
        epoch: u64,
        within: u64,
        cancel: &AtomicBool,
        closed: &AtomicBool,
    ) -> Result<()> {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let tab = &self.tabs[self.active];
            if tab.within > within || tab.epoch > epoch && !tab.loading {
                return Ok(());
            }
            if Instant::now() >= deadline {
                return Err(err("history action acknowledged; page readiness timed out"));
            }
            if let Err(error) = self.evaluate("0", true, deadline, cancel, closed)
                && error.transport
            {
                return Err(error);
            }
            thread::sleep(Duration::from_millis(50));
        }
    }
    fn click(
        &mut self,
        selector: &str,
        cancel: &AtomicBool,
        closed: &AtomicBool,
    ) -> Result<String> {
        let epoch = self.tabs[self.active].epoch;
        let point = self.on_node(selector, INPUT_POINT_JS, vec![], cancel, closed)?;
        if self.tabs[self.active].epoch != epoch {
            return Err(err("document changed before click; take a new snapshot"));
        }
        let x = point["x"]
            .as_f64()
            .ok_or_else(|| err("element has no clickable point"))?;
        let y = point["y"]
            .as_f64()
            .ok_or_else(|| err("element has no clickable point"))?;
        let session = self.session()?;
        self.call(
            Some(&session),
            "Page.bringToFront",
            json!({}),
            cancel,
            closed,
        )?;
        for kind in ["mouseMoved", "mousePressed", "mouseReleased"] {
            let mut params = json!({"type": kind, "x": x, "y": y});
            if kind != "mouseMoved" {
                params["button"] = "left".into();
                params["clickCount"] = 1.into();
            }
            self.call(
                Some(&session),
                "Input.dispatchMouseEvent",
                params,
                cancel,
                closed,
            )?;
        }
        self.settle(cancel, closed).map_err(crate::completed)?;
        Ok("Clicked".into())
    }
    fn scroll(
        &mut self,
        request: &Request,
        cancel: &AtomicBool,
        closed: &AtomicBool,
    ) -> Result<String> {
        let amount = f64::from(request.amount.unwrap_or(600));
        let (dx, dy) = match request.direction.as_str() {
            "left" => (-amount, 0.0),
            "right" => (amount, 0.0),
            "up" => (0.0, -amount),
            _ => (0.0, amount),
        };
        if request.selector.is_empty() {
            self.evaluate(
                &format!("window.scrollBy({dx},{dy});true"),
                false,
                Instant::now() + Duration::from_secs(10),
                cancel,
                closed,
            )?;
        } else {
            self.on_node(
                &request.selector,
                "function(x,y){this.scrollBy(x,y);return true;}",
                vec![json!(dx), json!(dy)],
                cancel,
                closed,
            )?;
        }
        Ok("Scrolled".into())
    }
    fn settle(&mut self, cancel: &AtomicBool, closed: &AtomicBool) -> Result<()> {
        let session = self.session()?;
        let result=self.call(Some(&session),"Runtime.evaluate",json!({"expression":"new Promise(done=>{requestAnimationFrame(()=>requestAnimationFrame(()=>done(true)));setTimeout(()=>done(true),200);})","returnByValue":true,"awaitPromise":true}),cancel,closed);
        if let Err(error) = result
            && error.transport
        {
            return Err(error);
        }
        self.wait_ready(cancel, closed)
    }
    fn press(&mut self, text: &str, cancel: &AtomicBool, closed: &AtomicBool) -> Result<()> {
        let key = parse_key(text)?;
        let session = self.session()?;
        for kind in ["keyDown", "keyUp"] {
            let mut params = json!({"type":kind,"key":key.key,"code":key.code,"windowsVirtualKeyCode":key.virtual_key,"modifiers":key.modifiers});
            if kind == "keyDown" && !key.text.is_empty() {
                params["text"] = key.text.clone().into();
            }
            self.call(
                Some(&session),
                "Input.dispatchKeyEvent",
                params,
                cancel,
                closed,
            )?;
        }
        Ok(())
    }
    fn wait(&mut self, request: &Request, cancel: &AtomicBool, closed: &AtomicBool) -> Result<()> {
        let deadline = Instant::now() + Duration::from_millis(request.timeout_ms.unwrap_or(10_000));
        let expression = if !request.selector.is_empty() {
            format!(
                "Boolean(document.querySelector({}))",
                serde_json::to_string(&request.selector).unwrap_or_default()
            )
        } else if let Some(text) = &request.text {
            format!(
                "Boolean(document.body&&document.body.innerText.includes({}))",
                serde_json::to_string(text).unwrap_or_default()
            )
        } else {
            "location.href".to_string()
        };
        loop {
            check_cancel(cancel, closed)?;
            if Instant::now() >= deadline {
                return Err(err("browser wait condition timed out"));
            }
            match self.evaluate(&expression, true, deadline, cancel, closed) {
                Ok(value)
                    if value.as_bool() == Some(true)
                        || !request.url.is_empty()
                            && value
                                .as_str()
                                .is_some_and(|url| url_matches(&request.url, url)) =>
                {
                    return Ok(());
                }
                Err(error) if error.transport => return Err(error),
                _ => (),
            }
            thread::sleep(Duration::from_millis(50));
        }
    }
}
impl Runtime {
    fn stop(&mut self) {
        if self.stopped {
            return;
        }
        self.stopped = true;
        self.socket.take();
        #[cfg(unix)]
        if let Ok(id) = i32::try_from(self.child.id()) {
            let _ = nix::sys::signal::killpg(
                nix::unistd::Pid::from_raw(id),
                nix::sys::signal::Signal::SIGTERM,
            );
        }
        let deadline = Instant::now() + Duration::from_millis(250);
        while Instant::now() < deadline {
            if self.child.try_wait().ok().flatten().is_some() {
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }
        #[cfg(unix)]
        if let Ok(id) = i32::try_from(self.child.id()) {
            let _ = nix::sys::signal::killpg(
                nix::unistd::Pid::from_raw(id),
                nix::sys::signal::Signal::SIGKILL,
            );
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
        if let Some(diagnostics) = &mut self.diagnostics {
            diagnostics.stop();
        }
    }
}
impl Drop for Runtime {
    fn drop(&mut self) {
        self.stop();
    }
}
fn bounded_log(log: &mut VecDeque<String>, mut line: String) {
    if line.len() > 4096 {
        let mut end = 4096;
        while !line.is_char_boundary(end) {
            end -= 1;
        }
        line.truncate(end);
    }
    if log.len() >= 200 {
        log.pop_front();
    }
    log.push_back(line);
}
fn js_value(mut result: Value) -> Result<Value> {
    if let Some(exception) = result.get("exceptionDetails") {
        return Err(err(format!(
            "page operation failed: {}",
            exception["exception"]["description"]
                .as_str()
                .or_else(|| exception["text"].as_str())
                .unwrap_or("JavaScript exception")
        )));
    }
    result["result"]
        .as_object_mut()
        .and_then(|object| object.remove("value"))
        .ok_or_else(|| {
            err("page operation returned no value; inspect the element and try a new snapshot")
        })
}
fn interactive_role(role: &str) -> bool {
    matches!(
        role,
        "button"
            | "link"
            | "textbox"
            | "searchbox"
            | "checkbox"
            | "radio"
            | "combobox"
            | "listbox"
            | "option"
            | "slider"
            | "spinbutton"
            | "switch"
            | "menuitem"
            | "menuitemcheckbox"
            | "menuitemradio"
            | "tab"
            | "treeitem"
    )
}
fn chrome_binary(environment: &BTreeMap<String, String>) -> Result<PathBuf> {
    if let Some(path) = environment
        .get("EV_BROWSER_CHROME")
        .filter(|s| !s.is_empty())
    {
        let path = PathBuf::from(path);
        if !path.is_absolute() || !executable(&path) {
            return Err(err(
                "EV_BROWSER_CHROME must be an absolute executable file path",
            ));
        }
        return Ok(path);
    }
    for base in std::env::split_paths(environment.get("PATH").map_or("", String::as_str)) {
        if !base.is_absolute() {
            continue;
        }
        for name in ["google-chrome", "chromium", "chromium-browser", "chrome"] {
            let path = base.join(name);
            if executable(&path) {
                return Ok(path);
            }
        }
    }
    #[cfg(target_os = "macos")]
    for path in [
        "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
        "/Applications/Chromium.app/Contents/MacOS/Chromium",
    ] {
        let path = PathBuf::from(path);
        if executable(&path) {
            return Ok(path);
        }
    }
    Err(err(
        "install Chrome or Chromium on the session PATH, or set EV_BROWSER_CHROME to an absolute executable path",
    ))
}
fn executable(path: &std::path::Path) -> bool {
    path.metadata().is_ok_and(|m| {
        #[cfg(unix)]
        let permitted = m.permissions().mode() & 0o111 != 0;
        #[cfg(not(unix))]
        let permitted = true;
        m.is_file() && permitted
    })
}

// use private channels with close-on-exec on both supported platforms.
fn cdp_channel() -> std::io::Result<(std::os::fd::OwnedFd, std::os::fd::OwnedFd)> {
    let (first, second) = std::os::unix::net::UnixStream::pair()?;
    Ok((first.into(), second.into()))
}

struct Cdp {
    input: BufReader<File>,
    output: File,
}
impl Cdp {
    fn new(input: File, output: File) -> Result<Self> {
        use nix::fcntl::{FcntlArg, OFlag, fcntl};
        for file in [&input, &output] {
            fcntl(file, FcntlArg::F_SETFL(OFlag::O_NONBLOCK)).map_err(|e| err(e.to_string()))?;
        }
        Ok(Self {
            input: BufReader::with_capacity(64 << 10, input),
            output,
        })
    }
    fn send(
        &mut self,
        text: &str,
        deadline: Instant,
        cancel: &AtomicBool,
        closed: &AtomicBool,
    ) -> Result<()> {
        let mut data = text.as_bytes().to_vec();
        data.push(0);
        let mut remaining = data.as_slice();
        while !remaining.is_empty() {
            check_cancel(cancel, closed)?;
            if Instant::now() >= deadline {
                return Err(transport("browser debugger write timed out"));
            }
            match self.output.write(remaining) {
                Ok(0) => return Err(transport("browser debugger short write")),
                Ok(n) => remaining = &remaining[n..],
                Err(e)
                    if matches!(
                        e.kind(),
                        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::Interrupted
                    ) =>
                {
                    thread::sleep(Duration::from_millis(5));
                }
                Err(_) => return Err(transport("browser debugger write failed")),
            }
        }
        Ok(())
    }
    fn read(
        &mut self,
        deadline: Instant,
        cancel: &AtomicBool,
        closed: &AtomicBool,
    ) -> Result<Vec<u8>> {
        let mut frame = Vec::new();
        let mut oversized = false;
        loop {
            check_cancel(cancel, closed)?;
            if Instant::now() >= deadline {
                return Err(transport("browser debugger request timed out"));
            }
            match self.input.fill_buf() {
                Ok([]) => return Err(transport("browser debugger connection closed")),
                Ok(bytes) => {
                    let end = bytes.iter().position(|b| *b == 0);
                    let n = end.map_or(bytes.len(), |n| n + 1);
                    if !oversized {
                        let part = if end.is_some() {
                            &bytes[..n - 1]
                        } else {
                            &bytes[..n]
                        };
                        if frame.len() + part.len() > 16 << 20 {
                            oversized = true;
                            frame.clear();
                        } else {
                            frame.extend_from_slice(part);
                        }
                    }
                    self.input.consume(n);
                    if end.is_some() {
                        if oversized {
                            return Err(err(
                                "browser reply exceeds 16 MiB; scope the snapshot or use a smaller viewport",
                            ));
                        }
                        return Ok(frame);
                    }
                }
                Err(e)
                    if matches!(
                        e.kind(),
                        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::Interrupted
                    ) =>
                {
                    thread::sleep(Duration::from_millis(5));
                }
                Err(_) => return Err(transport("browser debugger read failed")),
            }
        }
    }
}
fn private_profile() -> Result<(tempfile::TempDir, File)> {
    private_profile_in(&std::env::temp_dir())
}
fn private_profile_in(root: &std::path::Path) -> Result<(tempfile::TempDir, File)> {
    let profile = tempfile::Builder::new()
        .prefix("ev-chrome-")
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir_in(root)?;
    let pending = profile.path().join(".ev-owner.pending");
    let lock = OpenOptions::new()
        .create_new(true)
        .read(true)
        .write(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(&pending)?;
    lock.try_lock_exclusive()?;
    // publish only the locked inode; a concurrent sweep cannot see an unlocked owner.
    fs::rename(pending, profile.path().join(".ev-owner"))?;
    Ok((profile, lock))
}
fn sweep_profiles() {
    sweep_profiles_in(&std::env::temp_dir());
}
fn sweep_profiles_in(root: &std::path::Path) {
    let Ok(entries) = fs::read_dir(root) else {
        return;
    };
    for entry in entries.flatten() {
        if !entry
            .file_name()
            .to_string_lossy()
            .starts_with("ev-chrome-")
            || !entry.file_type().is_ok_and(|kind| kind.is_dir())
        {
            continue;
        }
        let path = entry.path();
        let Ok(lock) = OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(path.join(".ev-owner"))
        else {
            continue;
        };
        if lock.try_lock_exclusive().is_ok() {
            let _ = fs::remove_dir_all(path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, atomic::Ordering};
    fn pipes() -> (Cdp, Cdp) {
        let (a, b) = cdp_channel().unwrap();
        let (c, d) = cdp_channel().unwrap();
        (
            Cdp::new(File::from(a), File::from(d)).unwrap(),
            Cdp::new(File::from(c), File::from(b)).unwrap(),
        )
    }
    fn runtime(cdp: Cdp) -> Runtime {
        let profile = tempfile::tempdir().unwrap();
        let lock = File::create(profile.path().join(".ev-owner")).unwrap();
        let mut command = Command::new("/bin/sleep");
        command
            .arg("30")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .process_group(0);
        Runtime {
            child: command.spawn().unwrap(),
            _profile: profile,
            _profile_lock: lock,
            socket: Some(cdp),
            diagnostics: None,
            stopped: false,
            deadline: Instant::now() + Duration::from_secs(45),
            next: 0,
            tabs: vec![Tab {
                id: "tab1".into(),
                target: "t1".into(),
                session: "s1".into(),
                url: "http://localhost/one".into(),
                refs: BTreeMap::new(),
                console: VecDeque::new(),
                errors: VecDeque::new(),
                epoch: 0,
                frame: String::new(),
                loader: String::new(),
                loaded: BTreeSet::new(),
                loading: false,
                within: 0,
            }],
            active: 0,
            next_tab: 1,
            guarded: BTreeMap::new(),
            width: 1280,
            height: 720,
        }
    }
    fn respond(peer: &mut Cdp, result: &Value) -> Value {
        let off = AtomicBool::new(false);
        let deadline = Instant::now() + Duration::from_secs(2);
        let request: Value =
            serde_json::from_slice(&peer.read(deadline, &off, &off).unwrap()).unwrap();
        peer.send(
            &json!({"id":request["id"],"result":result}).to_string(),
            deadline,
            &off,
            &off,
        )
        .unwrap();
        request
    }
    #[test]
    fn opaque_snapshot_references_stay_stable_and_are_invalid_after_navigation() {
        let (parent, mut peer) = pipes();
        let fixture = thread::spawn(move || {
            let tree = json!({"nodes":[{"role":{"value":"button"},"name":{"value":"Run"},"backendDOMNodeId":7}]});
            assert_eq!(
                respond(&mut peer, &tree)["method"],
                "Accessibility.getFullAXTree"
            );
            respond(&mut peer, &tree);
            respond(&mut peer, &tree);
        });
        let mut runtime = runtime(parent);
        let off = AtomicBool::new(false);
        let mut next = 0;
        assert!(
            runtime
                .snapshot("", true, &mut next, &off, &off)
                .unwrap()
                .contains("ref=e1")
        );
        assert!(
            runtime
                .snapshot("", true, &mut next, &off, &off)
                .unwrap()
                .contains("ref=e1")
        );
        runtime.event(&json!({"sessionId":"s1","method":"Page.frameNavigated","params":{"frame":{"url":"http://localhost/two"}}})).unwrap();
        assert!(runtime.backend("@e1", &off, &off).is_err());
        assert!(
            runtime
                .snapshot("", true, &mut next, &off, &off)
                .unwrap()
                .contains("ref=e2")
        );
        fixture.join().unwrap();
    }
    #[test]
    fn popup_is_resumed_and_dialog_is_dismissed_before_main_reply() {
        let (parent, mut peer) = pipes();
        let fixture = thread::spawn(move || {
            let off = AtomicBool::new(false);
            let deadline = Instant::now() + Duration::from_secs(2);
            let request: Value =
                serde_json::from_slice(&peer.read(deadline, &off, &off).unwrap()).unwrap();
            peer.send(&json!({"method":"Target.attachedToTarget","params":{"sessionId":"popup","targetInfo":{"targetId":"t2"},"waitingForDebugger":true}}).to_string(),deadline,&off,&off).unwrap();
            let enable: Value =
                serde_json::from_slice(&peer.read(deadline, &off, &off).unwrap()).unwrap();
            assert_eq!(enable["method"], "Page.enable");
            let resume: Value =
                serde_json::from_slice(&peer.read(deadline, &off, &off).unwrap()).unwrap();
            assert_eq!(resume["method"], "Runtime.runIfWaitingForDebugger");
            peer.send(&json!({"sessionId":"popup","method":"Page.javascriptDialogOpening","params":{"type":"alert"}}).to_string(),deadline,&off,&off).unwrap();
            let dismiss: Value =
                serde_json::from_slice(&peer.read(deadline, &off, &off).unwrap()).unwrap();
            assert_eq!(dismiss["method"], "Page.handleJavaScriptDialog");
            assert_eq!(dismiss["params"]["accept"], false);
            peer.send(
                &json!({"id":request["id"],"result":{}}).to_string(),
                deadline,
                &off,
                &off,
            )
            .unwrap();
        });
        let mut runtime = runtime(parent);
        let off = AtomicBool::new(false);
        runtime
            .call(None, "Target.getTargets", json!({}), &off, &off)
            .unwrap();
        assert_eq!(runtime.guarded["t2"], "popup");
        fixture.join().unwrap();
    }
    #[test]
    fn cancellation_interrupts_a_pending_pipe_read() {
        let (parent, _peer) = pipes();
        let mut runtime = runtime(parent);
        let cancel = Arc::new(AtomicBool::new(false));
        let update = cancel.clone();
        let thread = thread::spawn(move || {
            thread::sleep(Duration::from_millis(30));
            update.store(true, Ordering::Release);
        });
        let started = Instant::now();
        assert!(
            runtime
                .call(
                    None,
                    "Target.getTargets",
                    json!({}),
                    &cancel,
                    &AtomicBool::new(false)
                )
                .unwrap_err()
                .transport
        );
        assert!(started.elapsed() < Duration::from_secs(1));
        thread.join().unwrap();
    }
    #[test]
    fn oversized_frames_are_bounded_and_drained_before_next_reply() {
        let (mut parent, mut peer) = pipes();
        let fixture = thread::spawn(move || {
            let off = AtomicBool::new(false);
            let deadline = Instant::now() + Duration::from_secs(5);
            peer.send(&"x".repeat((16 << 20) + 1), deadline, &off, &off)
                .unwrap();
            peer.send("{}", deadline, &off, &off).unwrap();
        });
        let off = AtomicBool::new(false);
        let deadline = Instant::now() + Duration::from_secs(5);
        assert!(!parent.read(deadline, &off, &off).unwrap_err().transport);
        assert_eq!(parent.read(deadline, &off, &off).unwrap(), b"{}");
        fixture.join().unwrap();
    }
    #[test]
    fn navigation_waits_for_the_acknowledged_loader_not_old_page_readiness() {
        let (parent, mut peer) = pipes();
        let fixture = thread::spawn(move || {
            let off = AtomicBool::new(false);
            let deadline = Instant::now() + Duration::from_secs(2);
            let navigation: Value =
                serde_json::from_slice(&peer.read(deadline, &off, &off).unwrap()).unwrap();
            assert_eq!(navigation["method"], "Page.navigate");
            peer.send(
                &json!({"id":navigation["id"],"result":{"loaderId":"new-loader"}}).to_string(),
                deadline,
                &off,
                &off,
            )
            .unwrap();
            // the previous page can remain complete until the new navigation commits.
            respond(&mut peer, &json!({"result":{"value":0}}));
            let poll: Value =
                serde_json::from_slice(&peer.read(deadline, &off, &off).unwrap()).unwrap();
            peer.send(&json!({"sessionId":"s1","method":"Page.frameNavigated","params":{"frame":{"id":"main","loaderId":"new-loader","url":"http://localhost/two"}}}).to_string(),deadline,&off,&off).unwrap();
            peer.send(&json!({"sessionId":"s1","method":"Page.lifecycleEvent","params":{"frameId":"main","loaderId":"new-loader","name":"DOMContentLoaded"}}).to_string(),deadline,&off,&off).unwrap();
            peer.send(
                &json!({"id":poll["id"],"result":{"result":{"value":0}}}).to_string(),
                deadline,
                &off,
                &off,
            )
            .unwrap();
        });
        let mut runtime = runtime(parent);
        let off = AtomicBool::new(false);
        runtime
            .navigate("http://localhost/two", &off, &off)
            .unwrap();
        assert_eq!(runtime.tabs[0].url, "http://localhost/two");
        assert!(runtime.tabs[0].loaded.contains("new-loader"));
        fixture.join().unwrap();
    }
    #[test]
    fn page_exceptions_are_distinct_from_transport_failures() {
        let error = js_value(
            json!({"exceptionDetails":{"text":"failed","exception":{"description":"bad node"}}}),
        )
        .unwrap_err();
        assert!(!error.transport);
        assert!(error.to_string().contains("bad node"));
    }
}

#[cfg(test)]
mod profile_tests {
    use super::*;
    #[test]
    fn profiles_are_private_and_a_sweep_cannot_remove_an_active_owner() {
        let root = tempfile::tempdir().unwrap();
        let (profile, lock) = private_profile_in(root.path()).unwrap();
        assert_eq!(
            profile.path().metadata().unwrap().permissions().mode() & 0o077,
            0
        );
        assert_eq!(lock.metadata().unwrap().permissions().mode() & 0o077, 0);
        sweep_profiles_in(root.path());
        assert!(profile.path().exists());
        // concurrent subprocess forks can briefly inherit the open file description.
        FileExt::unlock(&lock).unwrap();
        drop(lock);
        sweep_profiles_in(root.path());
        assert!(!profile.path().exists());
    }
    #[test]
    fn concurrent_startup_and_sweeping_keep_every_locked_profile() {
        let root = tempfile::tempdir().unwrap();
        let sweep_root = root.path().to_path_buf();
        let sweep = std::thread::spawn(move || {
            for _ in 0..100 {
                sweep_profiles_in(&sweep_root);
                std::thread::yield_now();
            }
        });
        let mut profiles = Vec::new();
        for _ in 0..40 {
            let (profile, lock) = private_profile_in(root.path()).unwrap();
            assert!(profile.path().exists());
            profiles.push((profile, lock));
        }
        sweep.join().unwrap();
        assert!(profiles.iter().all(|(profile, _)| profile.path().exists()));
    }
}

struct Diagnostics {
    stop: Arc<AtomicBool>,
    text: Arc<Mutex<Vec<u8>>>,
    reader: Option<std::thread::JoinHandle<()>>,
}
impl Diagnostics {
    fn new(mut output: ChildStderr) -> Result<Self> {
        use nix::fcntl::{FcntlArg, OFlag, fcntl};
        fcntl(&output, FcntlArg::F_SETFL(OFlag::O_NONBLOCK)).map_err(|e| err(e.to_string()))?;
        let stop = Arc::new(AtomicBool::new(false));
        let stopping = stop.clone();
        let text = Arc::new(Mutex::new(Vec::new()));
        let captured = text.clone();
        let reader = thread::spawn(move || {
            let mut bytes = [0u8; 8192];
            loop {
                match output.read(&mut bytes) {
                    Ok(0) => break,
                    Ok(n) => {
                        if let Ok(mut text) = captured.lock() {
                            let keep = n.min(4096usize.saturating_sub(text.len()));
                            text.extend_from_slice(&bytes[..keep]);
                        }
                    }
                    Err(e)
                        if matches!(
                            e.kind(),
                            std::io::ErrorKind::WouldBlock | std::io::ErrorKind::Interrupted
                        ) =>
                    {
                        if stopping.load(Ordering::Acquire) {
                            break;
                        }
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });
        Ok(Self {
            stop,
            text,
            reader: Some(reader),
        })
    }
    fn text(&self) -> String {
        self.text.lock().map_or_else(
            |_| String::new(),
            |text| String::from_utf8_lossy(&text).into_owned(),
        )
    }
    fn stop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(reader) = self.reader.take() {
            let _ = reader.join();
        }
    }
}
impl Drop for Diagnostics {
    fn drop(&mut self) {
        self.stop();
    }
}

fn url_matches(pattern: &str, address: &str) -> bool {
    let pattern = pattern.as_bytes();
    let address = address.as_bytes();
    let (mut p, mut a, mut star, mut retry) = (0usize, 0usize, None, 0usize);
    while a < address.len() {
        if pattern.get(p) == Some(&b'*') {
            star = Some(p);
            p += 1;
            retry = a;
        } else if pattern.get(p) == address.get(a) {
            p += 1;
            a += 1;
        } else if let Some(index) = star {
            retry += 1;
            a = retry;
            p = index + 1;
        } else {
            return false;
        }
    }
    while pattern.get(p) == Some(&b'*') {
        p += 1;
    }
    p == pattern.len()
}

#[cfg(test)]
mod navigation_tests {
    use super::*;
    #[test]
    fn url_wait_patterns_match_the_whole_address() {
        assert!(url_matches(
            "**/account/*",
            "https://example.test/account/é"
        ));
        assert!(url_matches(
            "https://example.test/a*bc",
            "https://example.test/axyzbc"
        ));
        assert!(!url_matches(
            "https://example.test/login",
            "https://example.test/login/extra"
        ));
        assert!(!url_matches("**/done", "https://example.test/done/extra"));
    }
}

struct KeyInput {
    key: String,
    code: String,
    virtual_key: u32,
    text: String,
    modifiers: u32,
}
fn parse_key(text: &str) -> Result<KeyInput> {
    let mut modifiers = 0u32;
    let mut parts = text.split('+').collect::<Vec<_>>();
    let key = parts.pop().unwrap_or("");
    for modifier in parts {
        modifiers |= match modifier.to_ascii_lowercase().as_str() {
            "alt" => 1,
            "control" | "ctrl" => 2,
            "meta" | "command" | "cmd" => 4,
            "shift" => 8,
            _ => return Err(err("unknown key modifier")),
        };
    }
    let (code, virtual_key, printable) = match key {
        "Enter" => ("Enter".to_string(), 13, "\r".to_string()),
        "Tab" => ("Tab".into(), 9, String::new()),
        "Escape" | "Esc" => ("Escape".into(), 27, String::new()),
        "Backspace" => ("Backspace".into(), 8, String::new()),
        "Insert" => ("Insert".into(), 45, String::new()),
        "Delete" => ("Delete".into(), 46, String::new()),
        "ArrowLeft" => ("ArrowLeft".into(), 37, String::new()),
        "ArrowUp" => ("ArrowUp".into(), 38, String::new()),
        "ArrowRight" => ("ArrowRight".into(), 39, String::new()),
        "ArrowDown" => ("ArrowDown".into(), 40, String::new()),
        "Home" => ("Home".into(), 36, String::new()),
        "End" => ("End".into(), 35, String::new()),
        "PageUp" => ("PageUp".into(), 33, String::new()),
        "PageDown" => ("PageDown".into(), 34, String::new()),
        "Space" => ("Space".into(), 32, " ".into()),
        key if key.chars().count() == 1 => {
            let ch = key.chars().next().expect("one char");
            let code = if ch.is_ascii_alphabetic() {
                format!("Key{}", ch.to_ascii_uppercase())
            } else if ch.is_ascii_digit() {
                format!("Digit{ch}")
            } else {
                String::new()
            };
            let virtual_key = if ch.is_ascii_alphanumeric() {
                u32::from(ch.to_ascii_uppercase())
            } else {
                0
            };
            (code, virtual_key, key.into())
        }
        _ => {
            return Err(err(
                "unsupported key; use Enter, Tab, Escape, arrows or one character",
            ));
        }
    };
    let mut key = if key == "Space" {
        " ".to_string()
    } else {
        key.to_string()
    };
    let mut printable = printable;
    if modifiers & 8 != 0 && key.chars().count() == 1 {
        key = key.to_uppercase();
        printable.clone_from(&key);
    }
    if modifiers.trailing_zeros() < 3 {
        printable.clear();
    }
    Ok(KeyInput {
        key,
        code,
        virtual_key,
        text: printable,
        modifiers,
    })
}

#[cfg(test)]
mod key_tests {
    use super::*;
    #[test]
    fn key_chords_preserve_shift_digits_and_unicode() {
        let key = parse_key("Shift+a").unwrap();
        assert_eq!(key.key, "A");
        assert_eq!(key.text, "A");
        assert_eq!(key.code, "KeyA");
        let key = parse_key("Control+1").unwrap();
        assert_eq!(key.code, "Digit1");
        assert_eq!(key.text, "");
        let key = parse_key("é").unwrap();
        assert_eq!(key.text, "é");
        assert_eq!(key.code, "");
        assert_eq!(key.virtual_key, 0);
        assert_eq!(parse_key("Space").unwrap().key, " ");
        assert_eq!(parse_key("Insert").unwrap().virtual_key, 45);
    }
}
