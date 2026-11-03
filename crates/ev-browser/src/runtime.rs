mod cdp;
mod diagnostics;
mod keys;
mod profile;

use cdp::{Cdp, channel};
use diagnostics::Diagnostics;
use keys::parse_key;
use profile::{private_profile, sweep_profiles};

use crate::{Config, Observation, Request, Result, check_cancel, err, transport};
use base64::{Engine, engine::general_purpose::STANDARD};
use command_fds::{CommandFdExt, FdMapping};
use fs2::FileExt;
use serde_json::{Value, json};
#[cfg(unix)]
use std::os::unix::{fs::PermissionsExt, process::CommandExt};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    fs::{self, File},
    io::Write,
    path::PathBuf,
    process::{Child, Command, Stdio},
    sync::atomic::AtomicBool,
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
    title: String,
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
pub(crate) struct StartupFailure {
    pub error: crate::Error,
    pub owner: Option<Box<Runtime>>,
}
impl From<crate::Error> for StartupFailure {
    fn from(error: crate::Error) -> Self {
        Self { error, owner: None }
    }
}
impl From<std::io::Error> for StartupFailure {
    fn from(error: std::io::Error) -> Self {
        crate::Error::from(error).into()
    }
}
#[derive(Clone, Copy)]
enum CleanupState {
    Active,
    Signaled(std::result::Result<(), nix::errno::Errno>),
    Reaped(std::result::Result<(), nix::errno::Errno>),
    Done,
}
pub(crate) struct Runtime {
    child: Child,
    profile: tempfile::TempDir,
    socket: Option<Cdp>,
    diagnostics: Option<Diagnostics>,
    cleanup: CleanupState,
    deadline: Instant,
    profile_lock: File,
    next: u64,
    tabs: Vec<Tab>,
    active: usize,
    next_tab: u64,
    guarded: BTreeMap<String, String>,
    closing: BTreeSet<String>,
    width: u32,
    height: u32,
}
impl Runtime {
    pub fn start(
        config: &Config,
        cancel: &AtomicBool,
        closed: &AtomicBool,
    ) -> std::result::Result<Self, StartupFailure> {
        check_cancel(cancel, closed)?;
        let binary = chrome_binary(&config.environment)?;
        sweep_profiles();
        let (profile, profile_lock) = private_profile()?;
        let mut marker = &profile_lock;
        marker.write_all(b"pending")?;
        let (parent_output, child_input) = channel()?;
        let (parent_input, child_output) = channel()?;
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
                "--mute-audio",
            ])
            .arg(format!("--user-data-dir={}", profile.path().display()))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped());
        #[cfg(target_os = "macos")]
        command.arg("--use-mock-keychain");
        #[cfg(target_os = "linux")]
        command.arg("--password-store=basic");
        command.arg("about:blank");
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
        let cdp = Cdp::new(parent_input, parent_output)?;
        let child = command
            .spawn()
            .map_err(|e| err(format!("start Chrome: {e}")))?;
        let mut runtime = Self {
            child,
            profile,
            socket: Some(cdp),
            diagnostics: None,
            cleanup: CleanupState::Active,
            deadline: Instant::now() + Duration::from_secs(10),
            profile_lock,
            next: 0,
            tabs: Vec::new(),
            active: 0,
            next_tab: 0,
            guarded: BTreeMap::new(),
            closing: BTreeSet::new(),
            width: 1280,
            height: 720,
        };
        runtime.profile.disable_cleanup(true);
        drop(command);
        let initialized: Result<()> = (|| {
            runtime.publish_group()?;
            runtime.diagnostics = Some(Diagnostics::new(
                runtime.child.stderr.take().expect("piped Chrome stderr"),
            )?);
            runtime.initialize(cancel, closed)
        })();
        if let Err(mut error) = initialized {
            if let Err(cleanup) = runtime.stop() {
                error.kind = crate::FailureKind::Cleanup;
                error.message = format!("{error}; {cleanup}");
            }
            let diagnostic = runtime
                .diagnostics
                .as_ref()
                .map(Diagnostics::text)
                .unwrap_or_default();
            error.message = format!("start Chrome: {}; {}", error.message, diagnostic.trim());
            if error.kind == crate::FailureKind::Cleanup {
                return Err(StartupFailure {
                    error,
                    owner: Some(Box::new(runtime)),
                });
            }
            return Err(error.into());
        }
        Ok(runtime)
    }
    fn publish_group(&self) -> Result<()> {
        let marker = self.child.id().to_string();
        std::os::unix::fs::FileExt::write_all_at(&self.profile_lock, marker.as_bytes(), 0)?;
        self.profile_lock.set_len(
            u64::try_from(marker.len()).map_err(|_| err("Chrome marker exceeds platform limit"))?,
        )?;
        Ok(())
    }
    fn initialize(&mut self, cancel: &AtomicBool, closed: &AtomicBool) -> Result<()> {
        self.call(
            None,
            "Browser.setDownloadBehavior",
            json!({"behavior":"deny"}),
            cancel,
            closed,
        )?;
        self.call(None,"Target.setAutoAttach",json!({"autoAttach":true,"waitForDebuggerOnStart":true,"flatten":true,"filter":[{"type":"page"}]}),cancel,closed)?;
        self.sync_tabs(cancel, closed)?;
        if self.tabs.is_empty() {
            self.new_tab("about:blank", cancel, closed)?;
        }
        self.attach(0, cancel, closed)?;
        Ok(())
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
        let abandonable = method == "Runtime.evaluate"
            && params["throwOnSideEffect"].as_bool() == Some(true)
            && deadline < self.deadline;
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
                .read(deadline, cancel, closed)
                .map_err(|mut error| {
                    if abandonable && error.kind == crate::FailureKind::Deadline {
                        error.kind = crate::FailureKind::Local;
                        error.outcome = crate::ActionOutcome::Unchanged;
                        error.message = "browser wait condition timed out".into();
                    }
                    error
                })?;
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
        self.closing
            .retain(|target| current.contains(&target.as_str()));
        let current = current
            .into_iter()
            .filter(|target| !self.closing.contains(*target))
            .collect::<Vec<_>>();
        let active = self.tabs.get(self.active).map(|tab| tab.target.clone());
        self.tabs
            .retain(|tab| current.contains(&tab.target.as_str()));
        for target in targets {
            if target["type"].as_str() != Some("page") {
                continue;
            }
            let Some(id) = target["targetId"].as_str() else {
                continue;
            };
            if self.closing.contains(id) {
                continue;
            }
            if let Some(tab) = self.tabs.iter_mut().find(|tab| tab.target == id) {
                tab.title = target["title"].as_str().unwrap_or("").into();
                tab.url = target["url"].as_str().unwrap_or("").into();
                continue;
            }
            self.next_tab += 1;
            self.tabs.push(Tab {
                id: format!("tab{}", self.next_tab),
                target: id.into(),
                title: target["title"].as_str().unwrap_or("").into(),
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
        self.active = active
            .and_then(|target| self.tabs.iter().position(|tab| tab.target == target))
            .unwrap_or(self.tabs.len());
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
            let setup: Result<()> = (|| {
                for method in [
                    "Page.enable",
                    "Runtime.enable",
                    "DOM.enable",
                    "Accessibility.enable",
                ] {
                    self.call(Some(&session), method, json!({}), cancel, closed)?;
                }
                self.call(
                    Some(&session),
                    "Page.setLifecycleEventsEnabled",
                    json!({"enabled":true}),
                    cancel,
                    closed,
                )?;
                self.call(Some(&session),"Emulation.setDeviceMetricsOverride",json!({"width":self.width,"height":self.height,"deviceScaleFactor":1,"mobile":false}),cancel,closed)?;
                let tree = self.call(
                    Some(&session),
                    "Page.getFrameTree",
                    json!({}),
                    cancel,
                    closed,
                )?;
                let frame = &tree["frameTree"]["frame"];
                let tab = &mut self.tabs[index];
                tab.frame = frame["id"].as_str().unwrap_or("").into();
                tab.loader = frame["loaderId"].as_str().unwrap_or("").into();
                if let Some(url) = frame["url"].as_str() {
                    tab.url = url.into();
                }
                Ok(())
            })();
            if let Err(error) = setup {
                return Err(self.rollback_attachment(index, error));
            }
        }
        self.active = index;
        Ok(())
    }
    fn rollback_attachment(&mut self, index: usize, mut error: crate::Error) -> crate::Error {
        let session = std::mem::take(&mut self.tabs[index].session);
        self.guarded.remove(&self.tabs[index].target);
        let tab = &mut self.tabs[index];
        tab.refs.clear();
        tab.frame.clear();
        tab.loader.clear();
        tab.loaded.clear();
        tab.loading = false;
        tab.epoch += 1;
        let deadline = self.deadline;
        self.deadline = Instant::now() + Duration::from_secs(2);
        let off = AtomicBool::new(false);
        let cleanup = self.call(
            None,
            "Target.detachFromTarget",
            json!({"sessionId":session}),
            &off,
            &off,
        );
        self.deadline = deadline;
        if let Err(cleanup) = cleanup {
            error.kind = crate::FailureKind::Transport;
            error.outcome = crate::ActionOutcome::Unknown;
            error.message = format!("{error}; detach partially configured browser tab: {cleanup}");
        }
        error
    }
    fn session(&self) -> Result<String> {
        self.tabs
            .get(self.active)
            .filter(|t| !t.session.is_empty())
            .map(|t| t.session.clone())
            .ok_or_else(|| err("no tab is active; use tabs and tab_switch or tab_new"))
    }
    fn new_tab(&mut self, url: &str, cancel: &AtomicBool, closed: &AtomicBool) -> Result<String> {
        self.sync_tabs(cancel, closed)?;
        if self.tabs.len() >= 32 {
            return Err(err("browser has too many tabs; close unused tabs first"));
        }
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
                && error.is_transport()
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
                Err(e) if e.is_transport() => return Err(e),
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
        render_snapshot(&mut self.tabs[self.active], nodes, interactive, next_ref)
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
            "read" => self.read_text(&request.selector, cancel, closed)?,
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
    fn read_text(
        &mut self,
        selector: &str,
        cancel: &AtomicBool,
        closed: &AtomicBool,
    ) -> Result<String> {
        let epoch = self
            .tabs
            .get(self.active)
            .ok_or_else(|| err("no active tab"))?
            .epoch;
        let value = if selector.is_empty() {
            self.evaluate("String(document.body?.innerText??document.documentElement?.textContent??'').slice(0,32768)",true,Instant::now()+Duration::from_secs(10),cancel,closed)?
        } else {
            self.on_node(selector,"function(limit){if(!this.isConnected)throw new Error('element detached');return String(this.innerText??this.textContent??'').slice(0,limit);}",vec![json!(32<<10)],cancel,closed)?
        };
        if self.tabs[self.active].epoch != epoch {
            return Err(err("page navigated during read; request a fresh read"));
        }
        value
            .as_str()
            .map(str::to_string)
            .ok_or_else(|| err("page text unavailable"))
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
                            "{} {} {} {}",
                            if index == self.active { "*" } else { " " },
                            tab.id,
                            tab.title,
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
                self.sync_tabs(cancel, closed)?;
                if self.tabs.len() == 1 {
                    return Err(err(
                        "cannot close the last tab; use close to stop the browser",
                    ));
                }
                let index = self
                    .tabs
                    .iter()
                    .position(|t| t.id == request.tab)
                    .ok_or_else(|| err("unknown tab id; use tabs"))?;
                let active = self.tabs.get(self.active).map(|tab| tab.target.clone());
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
                self.closing.insert(self.tabs[index].target.clone());
                self.tabs.remove(index);
                self.active = active
                    .and_then(|target| self.tabs.iter().position(|tab| tab.target == target))
                    .unwrap_or(0);
                if !self.tabs.is_empty() {
                    self.attach(self.active, cancel, closed)
                        .map_err(crate::completed)?;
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
        validate_png(&image, self.width, self.height)?;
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
                && error.is_transport()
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
            && error.is_transport()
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
                Err(error) if error.is_transport() => return Err(error),
                _ => (),
            }
            thread::sleep(Duration::from_millis(50));
        }
    }
}
impl Runtime {
    pub(crate) fn stop(&mut self) -> Result<()> {
        let group = nix::unistd::Pid::from_raw(
            i32::try_from(self.child.id())
                .map_err(|_| crate::cleanup("Chrome process id exceeds platform limit"))?,
        );
        match self.cleanup {
            CleanupState::Done => return Ok(()),
            CleanupState::Active => {
                self.socket.take();
                thread::sleep(Duration::from_millis(50));
                // the unreaped leader anchors this group id until the final signal.
                self.cleanup = CleanupState::Signaled(nix::sys::signal::killpg(
                    group,
                    nix::sys::signal::Signal::SIGKILL,
                ));
            }
            CleanupState::Signaled(Err(_)) => {
                self.cleanup = CleanupState::Signaled(nix::sys::signal::killpg(
                    group,
                    nix::sys::signal::Signal::SIGKILL,
                ));
            }
            CleanupState::Signaled(Ok(())) | CleanupState::Reaped(_) => (),
        }
        if let CleanupState::Signaled(signal) = self.cleanup {
            let deadline = Instant::now() + Duration::from_secs(2);
            loop {
                match self.child.try_wait() {
                    Ok(Some(_)) => {
                        self.cleanup = CleanupState::Reaped(signal);
                        break;
                    }
                    Ok(None) if Instant::now() < deadline => {
                        thread::sleep(Duration::from_millis(5));
                    }
                    Ok(None) => {
                        return Err(crate::cleanup(format!(
                            "Chrome cleanup unconfirmed; profile retained at {}",
                            self.profile.path().display()
                        )));
                    }
                    Err(error) => {
                        return Err(crate::cleanup(format!(
                            "reap Chrome; profile retained at {}: {error}",
                            self.profile.path().display()
                        )));
                    }
                }
            }
        }
        if let CleanupState::Reaped(signal) = self.cleanup {
            group_stop_error(signal, || nix::sys::signal::killpg(group, None)).map_err(
                |error| {
                    crate::cleanup(format!(
                        "stop Chrome group; profile retained at {}: {error}",
                        self.profile.path().display()
                    ))
                },
            )?;
        }
        if let Some(diagnostics) = &mut self.diagnostics {
            diagnostics.stop();
        }
        match fs::remove_dir_all(self.profile.path()) {
            Ok(()) => (),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => (),
            Err(error) => {
                return Err(crate::cleanup(format!(
                    "remove Chrome profile {}: {error}",
                    self.profile.path().display()
                )));
            }
        }
        FileExt::unlock(&self.profile_lock)
            .map_err(|error| crate::cleanup(format!("unlock Chrome profile: {error}")))?;
        self.cleanup = CleanupState::Done;
        Ok(())
    }
}
impl Drop for Runtime {
    fn drop(&mut self) {
        let _ = self.stop();
    }
}
fn group_stop_error(
    signal: std::result::Result<(), nix::errno::Errno>,
    probe: impl FnOnce() -> std::result::Result<(), nix::errno::Errno>,
) -> std::result::Result<(), nix::errno::Errno> {
    match signal {
        Ok(()) | Err(nix::errno::Errno::ESRCH) => Ok(()),
        Err(nix::errno::Errno::EPERM) if probe() == Err(nix::errno::Errno::ESRCH) => Ok(()),
        Err(error) => Err(error),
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
fn render_snapshot(
    tab: &mut Tab,
    nodes: &[Value],
    interactive: bool,
    next_ref: &mut u64,
) -> Result<String> {
    let mut text = crate::bounded(&format!("Page: {}\n", tab.url));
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
        if role.is_empty() || role == "InlineTextBox" || interactive && !interactive_role(role) {
            continue;
        }
        let backend = node["backendDOMNodeId"].as_u64().filter(|id| *id != 0);
        if backend.is_some_and(|id| !stable.contains_key(&id)) && *next_ref == u64::MAX {
            return Err(err("browser reference ids exhausted; start a new session"));
        }
        let new_reference = backend.is_some_and(|id| !stable.contains_key(&id));
        let reference = backend.map(|backend| {
            stable
                .get(&backend)
                .cloned()
                .unwrap_or_else(|| format!("e{}", *next_ref + 1))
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
            text.push_str("[observation truncated; scope the next snapshot/read with selector]\n");
            break;
        }
        text.push_str(&line);
        if new_reference {
            *next_ref += 1;
        }
        if let (Some(reference), Some(backend)) = (reference, backend) {
            stable.insert(backend, reference.clone());
            tab.refs.insert(reference, backend);
        }
    }
    Ok(text)
}
fn validate_png(data: &[u8], width: u32, height: u32) -> Result<()> {
    let mut decoder = png::Decoder::new(std::io::Cursor::new(data));
    let header = decoder
        .read_header_info()
        .map_err(|error| err(format!("invalid PNG screenshot: {error}")))?;
    let (w, h) = (header.width, header.height);
    if w == 0
        || h == 0
        || w > width.saturating_mul(4)
        || h > height.saturating_mul(4)
        || w > 16_384
        || h > 16_384
        || u64::from(w) * u64::from(h) > 64 << 20
    {
        return Err(err(
            "browser screenshot dimensions exceed the bounded viewport; use a smaller viewport",
        ));
    }
    Ok(())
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
mod tests;
