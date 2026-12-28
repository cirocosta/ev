//! Accessibility-first computer sessions. Native adapters never choose physical fallback.
mod launcher;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
mod recovery;
mod request;
mod sequence;
#[cfg(any(target_os = "macos", target_os = "linux"))]
mod transport;
#[cfg(any(target_os = "linux", test))]
mod x11_state;
#[cfg(target_os = "linux")]
pub use linux::worker as linux_worker;
/// Test-only backend injection for downstream tool tests.
#[cfg(any(test, feature = "test-support"))]
pub mod test_support;
#[cfg(test)]
mod tests;
pub use request::{ACTIONS, Request};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

pub type Result<T> = std::result::Result<T, Failure>;
#[derive(Clone, Debug)]
pub struct Failure {
    pub code: &'static str,
    pub message: String,
    pub delivery: &'static str,
    pub reset: bool,
    pub details: Option<SearchDetails>,
    /// confirmed posts before the failure, when partial input already landed.
    pub posts: Option<usize>,
}
#[derive(Clone, Debug, Serialize)]
pub struct SearchDetails {
    visited: usize,
    returned: usize,
    complete: bool,
    truncated: bool,
    reason: Option<&'static str>,
}
impl Failure {
    pub(crate) fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            delivery: "not_delivered",
            reset: false,
            details: None,
            posts: None,
        }
    }
    pub(crate) fn invalid(message: impl Into<String>) -> Self {
        Self::new("INVALID_ARGS", message)
    }
    #[cfg(any(target_os = "linux", test))]
    pub(crate) fn uncertain(mut self) -> Self {
        self.delivery = "uncertain";
        self
    }
    #[cfg(test)]
    pub(crate) fn reset(mut self) -> Self {
        self.reset = true;
        self
    }
}
impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}
impl std::error::Error for Failure {}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(crate) struct Node {
    pub id: String,
    #[serde(default)]
    pub role: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub name_truncated: bool,
    #[serde(default)]
    pub title_truncated: bool,
    #[serde(default)]
    pub value: Option<String>,
    #[serde(default)]
    pub states: HashMap<String, bool>,
    #[serde(default)]
    pub actions: Vec<String>,
    #[serde(default)]
    pub children: usize,
    #[serde(default)]
    pub app: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub bounds: crate::Rect,
    /// the owning process of a listed window, where the backend knows it;
    /// absent rather than null so element reads keep their shape.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
    /// the app bundle (macOS) or executable path of that process.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app_path: Option<String>,
}
#[derive(Clone)]
struct Entry {
    window: String,
    node: Node,
}
enum Work {
    Visit(Node, usize),
    Child(Node, usize, usize),
}
struct Snapshot {
    generation: String,
    entries: Vec<Entry>,
}
pub struct Context<'a> {
    pub cancelled: &'a AtomicBool,
    pub deadline: Instant,
}
impl Context<'_> {
    pub(crate) fn check(&self) -> Result<()> {
        if self.cancelled.load(Ordering::Acquire) {
            return Err(Failure::new("CANCELLED", "computer request cancelled"));
        }
        if Instant::now() >= self.deadline {
            return Err(Failure::new("TIMEOUT", "computer deadline elapsed"));
        }
        Ok(())
    }
    fn pause(&self) -> Result<()> {
        self.check()?;
        std::thread::sleep(
            Duration::from_millis(40).min(self.deadline.saturating_duration_since(Instant::now())),
        );
        self.check()
    }
}
trait Backend: Send {
    fn diagnostics(&mut self, cx: &Context<'_>) -> Result<Value>;
    fn windows(&mut self, cx: &Context<'_>) -> Result<Vec<Node>>;
    /// processes whose windows the last `windows` call could not all read.
    fn unread(&self) -> &[u32] {
        &[]
    }
    fn read(&mut self, node: &Node, window: &Node, cx: &Context<'_>) -> Result<Node>;
    fn child(&mut self, node: &Node, index: usize, cx: &Context<'_>) -> Result<Node>;
    fn act(&mut self, request: &Request, target: Option<&Node>, cx: &Context<'_>) -> Result<Value>;
    /// probe-based strand recovery; the desktop lock is held for the whole call.
    /// A backend without a global held-state probe cannot recover a strand.
    fn release_input(&mut self, _cx: &Context<'_>) -> Result<Value> {
        Err(Failure::new(
            "UNSUPPORTED",
            "held-state recovery is unavailable on this backend",
        ))
    }
    fn screenshot(&mut self, window: Option<&Node>, cx: &Context<'_>) -> Result<(Value, Vec<u8>)>;
    fn retain(&mut self, _ids: &[String], _cx: &Context<'_>) -> Result<()> {
        Ok(())
    }
}
#[derive(Default)]
pub struct Computer {
    backend: Option<Box<dyn Backend>>,
    windows: VecDeque<(String, Node)>,
    snapshots: VecDeque<Snapshot>,
    listings: VecDeque<Listing>,
}
/// What a recent `windows` call read, for `newer_than`.
struct Listing {
    id: String,
    /// native window ids; pruning retains them so a listed window keeps
    /// its native id.
    seen: HashSet<String>,
    /// processes with windows it may have missed. one of theirs could be as
    /// old as the listing, so none is called newer.
    unread: Vec<u32>,
}
impl Computer {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn is_open(&self) -> bool {
        self.backend.is_some()
    }
    pub fn close(&mut self) {
        self.backend = None;
        self.windows.clear();
        self.snapshots.clear();
        // a new helper assigns new native ids, so old listings would call
        // every window new.
        self.listings.clear();
    }
    pub fn execute(&mut self, request: &Request, cx: &Context<'_>) -> crate::Observation {
        let result = self.run(request, cx);
        match result {
            Ok((data, image)) => crate::Observation {
                text: json!({"ok":true,"action":request.action(),"data":data}).to_string(),
                image,
                failed: false,
            },
            Err(error) => {
                if error.reset {
                    self.close();
                }
                failure(Some(request.action()), &error)
            }
        }
    }
    fn backend(&mut self) -> Result<&mut (dyn Backend + '_)> {
        if self.backend.is_none() {
            #[cfg(target_os = "macos")]
            {
                self.backend = Some(Box::new(macos::Mac::new()));
            }
            #[cfg(target_os = "linux")]
            {
                self.backend = Some(Box::new(linux::Linux::new()));
            }
            #[cfg(not(any(target_os = "macos", target_os = "linux")))]
            return Err(Failure::new(
                "UNSUPPORTED",
                "computer supports Linux and macOS",
            ));
        }
        match self.backend.as_mut() {
            Some(backend) => Ok(backend.as_mut()),
            None => Err(Failure::new("INTERNAL", "computer backend unavailable")),
        }
    }
    fn window(&mut self, handle: &str, cx: &Context<'_>) -> Result<Node> {
        let node = self
            .windows
            .iter()
            .find(|(id, _)| id == handle)
            .map(|(_, n)| n.clone())
            .ok_or_else(|| {
                Failure::new(
                    "WINDOW_NOT_FOUND",
                    "unknown or expired window handle; use windows",
                )
            })?;
        self.backend()?.read(&node, &node, cx)
    }
    fn resolve(&mut self, reference: &str, cx: &Context<'_>) -> Result<(Node, String)> {
        let (generation, index) = reference
            .strip_prefix('@')
            .and_then(|s| s.split_once(':'))
            .ok_or_else(|| Failure::new("STALE_REF", "take a new snapshot"))?;
        let index: usize = index
            .parse()
            .map_err(|_| Failure::new("STALE_REF", "invalid ref"))?;
        let entry = self
            .snapshots
            .iter()
            .find(|s| s.generation == generation)
            .and_then(|s| s.entries.get(index))
            .cloned()
            .ok_or_else(|| Failure::new("STALE_REF", "snapshot expired; take a new snapshot"))?;
        let window = self.window(&entry.window, cx).map_err(|mut e| {
            if e.code == "WINDOW_NOT_FOUND" {
                e.code = "STALE_REF";
                e.message = "ref window expired".into();
            }
            e
        })?;
        Ok((
            self.backend()?.read(&entry.node, &window, cx)?,
            entry.window,
        ))
    }
    fn list(&mut self, request: &Request, cx: &Context<'_>) -> Result<Value> {
        let seen = if request.fields.contains_key("newer_than") {
            Some(
                self.listings
                    .iter()
                    .position(|listing| listing.id == request.string("newer_than"))
                    .ok_or_else(|| {
                        Failure::new(
                            "STALE_REF",
                            "unknown or expired listing; call windows again",
                        )
                    })?,
            )
        } else {
            None
        };
        let nodes = self.backend()?.windows(cx)?;
        let unread = self.backend()?.unread().to_vec();
        // every window read counts as seen, including rows the output limit drops.
        let listing = (request.action() == "windows").then(|| Listing {
            id: format!("l{}", uuid::Uuid::new_v4().simple()),
            seen: nodes.iter().take(256).map(|n| n.id.clone()).collect(),
            unread: unread.clone(),
        });
        let mut listed = Vec::new();
        let mut evicted = Vec::new();
        let mut bytes = 1024;
        let mut truncated = false;
        let pid = request.fields.get("pid").and_then(Value::as_u64);
        for node in nodes.into_iter().take(256) {
            if seen.is_some_and(|index| {
                let listing = &self.listings[index];
                listing.seen.contains(&node.id)
                    || node.pid.is_some_and(|pid| listing.unread.contains(&pid))
            }) || pid.is_some_and(|pid| node.pid.map(u64::from) != Some(pid))
                || !value_matches(
                    node.app_path.as_deref(),
                    request.string("app_path"),
                    request.string("match"),
                )
                || !matches_text(&node.app, request.string("app"), request.string("match"))
                || !matches_label(
                    &node.title,
                    request.string("title"),
                    request.string("match"),
                    node.title_truncated,
                )
            {
                continue;
            }
            let handle =
                if let Some((id, old)) = self.windows.iter_mut().find(|(_, n)| n.id == node.id) {
                    *old = node.clone();
                    id.clone()
                } else {
                    let id = format!("w{}", uuid::Uuid::new_v4().simple());
                    if self.windows.len() == 256
                        && let Some((old, _)) = self.windows.pop_front()
                    {
                        bytes += old.len() + 3;
                        evicted.push(old);
                    }
                    self.windows.push_back((id.clone(), node.clone()));
                    id
                };
            let mut row = json!({"window":handle,"app":node.app,"title":node.title,"title_truncated":node.title_truncated,"bounds":node.bounds});
            if let Some(pid) = node.pid {
                row["pid"] = pid.into();
            }
            if let Some(path) = node.app_path {
                row["app_path"] = path.into();
            }
            bytes += row.to_string().len();
            if bytes > 60 * 1024 {
                truncated = true;
                break;
            }
            listed.push(row);
        }
        let reason = if truncated {
            Some("output_limit")
        } else if unread.is_empty() {
            None
        } else {
            Some("unread_apps")
        };
        let mut data = json!({"windows":listed,"evicted_windows":evicted,"complete":reason.is_none(),"truncated":truncated,"reason":reason,"delivery":"not_delivered","retry_safe":true});
        if !unread.is_empty() {
            data["unread_pids"] = json!(unread);
        }
        if let Some(listing) = listing {
            data["listing"] = listing.id.as_str().into();
            if self.listings.len() == 4 {
                self.listings.pop_front();
            }
            self.listings.push_back(listing);
        }
        self.prune(cx)?;
        Ok(data)
    }
    #[allow(clippy::too_many_lines)] // one bounded traversal and publication transaction.
    fn observe(&mut self, request: &Request, cx: &Context<'_>) -> Result<Value> {
        let window = self.window(request.string("window"), cx)?;
        let root = if request.string("root").is_empty() {
            window
        } else {
            let (node, handle) = self.resolve(request.string("root"), cx)?;
            if handle != request.string("window") {
                return Err(Failure::invalid("root belongs to another window"));
            }
            node
        };
        let search = request.action() != "snapshot";
        let paged = request.fields.contains_key("child_offset");
        let child_offset = usize::try_from(request.number("child_offset", 0)).unwrap_or(usize::MAX);
        let root_children = root.children;
        let mut next_child = child_offset;
        let depth = usize::try_from(request.number(
            "depth",
            if paged {
                1
            } else if search {
                20
            } else {
                3
            },
        ))
        .unwrap_or(3);
        let max_nodes = usize::try_from(request.number("max_nodes", 500)).unwrap_or(500);
        self.prune(cx)?;
        let mut stack = vec![Work::Visit(root, 0)];
        let mut entries = Vec::new();
        let mut rows = Vec::new();
        let generation = uuid::Uuid::new_v4().simple().to_string();
        let mut reason = None;
        let mut bytes = 1024;
        let mut visited = 0;
        while let Some(work) = stack.pop() {
            if let Err(error) = cx.check() {
                reason = Some(error.code);
                break;
            }
            if visited == max_nodes && matches!(work, Work::Child(_, _, _)) {
                reason = Some("node_limit");
                break;
            }
            let (node, level) = match work {
                Work::Visit(node, level) => {
                    if entries.is_empty() {
                        visited += 1;
                    }
                    (node, level)
                }
                Work::Child(parent, child_index, level) => {
                    visited += 1;
                    if paged && level == 0 {
                        next_child = child_index;
                    }
                    if child_index + 1 < parent.children {
                        stack.push(Work::Child(parent.clone(), child_index + 1, level));
                    }
                    match self.backend()?.child(&parent, child_index, cx) {
                        Ok(child) => {
                            stack.push(Work::Visit(child, level + 1));
                        }
                        Err(error) if error.reset => return Err(error),
                        Err(error) if matches!(error.code, "TIMEOUT" | "CANCELLED") => {
                            reason = Some(error.code);
                            break;
                        }
                        Err(error) => {
                            reason = Some(error.code);
                            // inaccessible children consume budget but cannot trap every later page.
                            if paged && level == 0 {
                                next_child = child_index + 1;
                            }
                        }
                    }
                    continue;
                }
            };
            let index = entries.len();
            let selected = (!search
                || matches_text(&node.role, request.string("role"), request.string("match"))
                    && matches_label(
                        &node.name,
                        request.string("name"),
                        request.string("match"),
                        node.name_truncated,
                    )
                    && state_matches(&node, request.string("state")))
                && (request.string("mode") != "interactive"
                    || node.children > 0
                    || node
                        .actions
                        .iter()
                        .any(|a| !matches!(a.as_str(), "focus_element" | "scroll_into_view")));
            if selected {
                let compact = request.string("projection") == "compact";
                let mut row = json!({"ref":format!("@{generation}:{index}"),"depth":level,"role":node.role,"name":node.name,"children":node.children});
                if !compact || node.name_truncated {
                    row["name_truncated"] = node.name_truncated.into();
                }
                if !compact || node.value.is_some() {
                    row["value"] = json!(node.value);
                }
                if !compact || !node.states.is_empty() {
                    row["states"] = json!(node.states);
                }
                if !compact || !node.actions.is_empty() {
                    row["actions"] = json!(node.actions);
                }
                let size = row.to_string().len();
                if bytes + size > 60 * 1024 {
                    reason = Some("output_limit");
                    break;
                }
                bytes += size;
                rows.push(row);
            }
            entries.push(Entry {
                window: request.string("window").into(),
                node: node.clone(),
            });
            if paged && level == 1 {
                next_child += 1;
            }
            if node.children > 0 {
                if level >= depth {
                    if !paged {
                        reason.get_or_insert("depth_limit");
                    }
                    continue;
                }
                // fetch the next indexed child only after processing the preceding subtree.
                let start = if paged && level == 0 { child_offset } else { 0 };
                if start < node.children {
                    stack.push(Work::Child(node, start, level));
                }
            }
        }
        if search && rows.is_empty() {
            let mut error = Failure::new(
                match reason {
                    Some("TIMEOUT") => "TIMEOUT",
                    Some("CANCELLED") => "CANCELLED",
                    Some("PERMISSION_DENIED") => "PERMISSION_DENIED",
                    Some(_) => "LIMIT_EXCEEDED",
                    None => "ELEMENT_NOT_FOUND",
                },
                format!(
                    "no matching element observed; incomplete reason: {}",
                    reason.unwrap_or("none")
                ),
            );
            error.details = Some(SearchDetails {
                visited,
                returned: 0,
                complete: reason.is_none(),
                truncated: reason.is_some(),
                reason,
            });
            return Err(error);
        }
        let retained = entries.len();
        let mut evicted = Vec::new();
        while self.snapshots.len() >= 8
            || self
                .snapshots
                .iter()
                .map(|s| s.entries.len())
                .sum::<usize>()
                + retained
                > 4000
        {
            if let Some(old) = self.snapshots.pop_front() {
                evicted.push(old.generation);
            } else {
                break;
            }
        }
        self.snapshots.push_back(Snapshot {
            generation: generation.clone(),
            entries,
        });
        let mut data = json!({"generation":generation,"evicted_generations":evicted,"nodes":rows,"visited":visited,"returned":rows.len(),"complete":reason.is_none(),"truncated":reason.is_some(),"reason":reason,"delivery":"not_delivered","retry_safe":true});
        if paged {
            data["child_offset"] = child_offset.into();
            data["next_child_offset"] = if next_child < root_children {
                next_child.into()
            } else {
                Value::Null
            };
        }
        Ok(data)
    }
    fn prune(&mut self, cx: &Context<'_>) -> Result<()> {
        let ids: Vec<_> = self
            .windows
            .iter()
            .map(|(_, n)| n.id.clone())
            .chain(
                self.snapshots
                    .iter()
                    .flat_map(|s| s.entries.iter().map(|e| e.node.id.clone())),
            )
            .chain(
                self.listings
                    .iter()
                    .flat_map(|listing| listing.seen.iter().cloned()),
            )
            .collect::<std::collections::HashSet<_>>()
            .into_iter()
            .collect();
        self.backend()?.retain(&ids, cx)
    }
    fn capture(&mut self, request: &Request, cx: &Context<'_>) -> Result<(Value, Vec<u8>)> {
        let window = if request.string("window").is_empty() {
            None
        } else {
            Some(self.window(request.string("window"), cx)?)
        };
        let (mut data, bytes) = self.backend()?.screenshot(window.as_ref(), cx)?;
        cx.check()?;
        let normalized = crate::clean_png(&bytes);
        cx.check()?;
        let (image, width, height) = normalized.map_err(|_| {
            Failure::new(
                "LIMIT_EXCEEDED",
                "capture exceeds image bounds or has invalid PNG",
            )
        })?;
        if let (Some(w), Some(h)) = (
            data["logical_width"].as_f64(),
            data["logical_height"].as_f64(),
        ) {
            let sx = f64::from(width) / w;
            let sy = f64::from(height) / h;
            if !(0.5..=4.0).contains(&sx) || !(0.5..=4.0).contains(&sy) || (sx - sy).abs() > 0.02 {
                return Err(Failure::new(
                    "ACTION_FAILED",
                    "capture geometry cannot be mapped to logical coordinates",
                ));
            }
            data["pixels_per_point_x"] = sx.into();
            data["pixels_per_point_y"] = sy.into();
        }
        data["timestamp_unix_ms"] = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis()
            .to_string()
            .into();
        data["pixel_width"] = width.into();
        data["pixel_height"] = height.into();
        read_delivery(&mut data);
        Ok((data, image))
    }
    /// physical window input re-checks the bounds listed at `windows` time so a
    /// moved or resized window fails before any input is planned.
    fn verified_bounds(&self, request: &Request, target: Option<&Node>) -> Result<()> {
        if !matches!(
            request.action(),
            "physical_click" | "physical_drag" | "physical_scroll"
        ) || request.string("space") != "window"
        {
            return Ok(());
        }
        let observed = self
            .windows
            .iter()
            .find(|(id, _)| id == request.string("window"))
            .map(|(_, n)| n.bounds);
        if target.as_ref().map(|n| n.bounds) != observed {
            return Err(Failure::new(
                "STALE_REF",
                "window geometry changed since windows; refresh before physical input",
            ));
        }
        Ok(())
    }
    /// the ref form of wait: one total deadline spans every poll, and each
    /// poll re-resolves the ref with normal identity validation, so no node
    /// state is cached across polls and an identity change surfaces as
    /// `STALE_REF` instead of a silent re-match.
    fn wait_ref(&mut self, request: &Request, cx: &Context<'_>) -> Result<Value> {
        let mut last: Option<Node> = None;
        loop {
            let node = match self.resolve(request.string("ref"), cx) {
                Ok((node, _)) => node,
                Err(mut error) => {
                    if error.code == "TIMEOUT"
                        && let Some(observed) = &last
                    {
                        describe_last_poll(&mut error, observed, request);
                    }
                    return Err(error);
                }
            };
            if value_matches(
                node.value.as_deref(),
                request.string("value"),
                request.string("match"),
            ) && state_matches(&node, request.string("state"))
            {
                let mut data = serde_json::to_value(node)
                    .map_err(|_| Failure::new("INTERNAL", "encode node"))?;
                data.as_object_mut().map(|v| v.remove("id"));
                read_delivery(&mut data);
                break Ok(data);
            }
            last = Some(node);
            if let Err(mut stopped) = cx.pause() {
                if stopped.code == "TIMEOUT"
                    && let Some(observed) = &last
                {
                    describe_last_poll(&mut stopped, observed, request);
                }
                return Err(stopped);
            }
        }
    }
    fn run(&mut self, request: &Request, cx: &Context<'_>) -> Result<(Value, Vec<u8>)> {
        cx.check()?;
        let action = request.action();
        let physical = action.starts_with("physical_")
            || matches!(
                action,
                "press" | "focus_window" | "focus_element" | "release_input"
            );
        let _desktop = if physical {
            Some(loop {
                cx.check()?;
                match crate::DESKTOP.try_lock() {
                    Ok(guard) => break guard,
                    Err(std::sync::TryLockError::WouldBlock) => cx.pause()?,
                    Err(_) => return Err(Failure::new("INTERNAL", "desktop input lock poisoned")),
                }
            })
        } else {
            None
        };
        let data = match action {
            "diagnostics" => {
                let mut data = self.backend()?.diagnostics(cx)?;
                read_delivery(&mut data);
                data
            }
            "windows" => self.list(request, cx)?,
            "wait_window" => loop {
                let data = self.list(request, cx)?;
                if data["windows"].as_array().is_some_and(|v| !v.is_empty()) {
                    break data;
                }
                cx.pause()?;
            },
            "snapshot" | "find" => self.observe(request, cx)?,
            "wait" if request.fields.contains_key("ref") => self.wait_ref(request, cx)?,
            "wait" => loop {
                match self.observe(request, cx) {
                    Ok(data) => break data,
                    Err(error) if matches!(error.code, "ELEMENT_NOT_FOUND" | "LIMIT_EXCEEDED") => {
                        if let Err(mut stopped) = cx.pause() {
                            if stopped.code == "TIMEOUT" {
                                // these counts describe the last poll, not the full wait interval.
                                stopped.details = error.details;
                            }
                            return Err(stopped);
                        }
                    }
                    Err(error) => return Err(error),
                }
            },
            "get" => {
                let (node, _) = self.resolve(request.string("ref"), cx)?;
                let mut data = serde_json::to_value(node)
                    .map_err(|_| Failure::new("INTERNAL", "encode node"))?;
                data.as_object_mut().map(|v| v.remove("id"));
                read_delivery(&mut data);
                data
            }
            "screenshot" => {
                return self.capture(request, cx);
            }
            // held-state recovery reads and clears global input state; it has
            // no target and needs no verified bounds.
            "release_input" => self.backend()?.release_input(cx)?,
            _ => {
                let target = if !request.string("ref").is_empty() {
                    Some(self.resolve(request.string("ref"), cx)?.0)
                } else if !request.string("window").is_empty() {
                    Some(self.window(request.string("window"), cx)?)
                } else {
                    None
                };
                self.verified_bounds(request, target.as_ref())?;
                if matches!(action, "check" | "uncheck") {
                    let checked = target
                        .as_ref()
                        .and_then(|n| n.states.get("checked"))
                        .ok_or_else(|| {
                            Failure::new(
                                "UNSUPPORTED",
                                "checked state unavailable; no toggle dispatched",
                            )
                        })?;
                    if *checked == (action == "check") {
                        return Ok((
                            json!({"already_satisfied":true,"delivery":"not_delivered","retry_safe":true}),
                            Vec::new(),
                        ));
                    }
                }
                self.backend()?.act(request, target.as_ref(), cx)?
            }
        };
        Ok((data, Vec::new()))
    }
}
pub fn failure(action: Option<&str>, error: &Failure) -> crate::Observation {
    let mut body = json!({"code":error.code,"message":error.message,"delivery":error.delivery,"retry_safe":error.delivery == "not_delivered"});
    if let Some(details) = &error.details {
        body["details"] = json!(details);
    }
    if let Some(posts) = error.posts {
        body["posts_delivered"] = json!(posts);
    }
    crate::Observation {
        text: json!({"ok":false,"action":action,"error":body}).to_string(),
        failed: true,
        ..Default::default()
    }
}
fn read_delivery(data: &mut Value) {
    data["delivery"] = "not_delivered".into();
    data["retry_safe"] = true.into();
}
fn matches_label(actual: &str, pattern: &str, mode: &str, truncated: bool) -> bool {
    if truncated && !pattern.is_empty() {
        return mode == "contains"
            && actual
                .strip_suffix("...")
                .unwrap_or(actual)
                .to_lowercase()
                .contains(&pattern.to_lowercase());
    }
    matches_text(actual, pattern, mode)
}
fn matches_text(actual: &str, pattern: &str, mode: &str) -> bool {
    pattern.is_empty()
        || if mode == "contains" {
            actual.to_lowercase().contains(&pattern.to_lowercase())
        } else {
            actual == pattern
        }
}
/// an empty pattern is no predicate; a stated predicate never matches an
/// omitted value, because protected and oversized values observe as None.
fn value_matches(value: Option<&str>, pattern: &str, mode: &str) -> bool {
    if pattern.is_empty() {
        return true;
    }
    value.is_some_and(|actual| matches_text(actual, pattern, mode))
}
/// the ref-wait timeout describes the last poll's observation, not the whole
/// interval and not permanent absence; the observed value is what the caller
/// would have to fetch with get otherwise.
fn describe_last_poll(error: &mut Failure, node: &Node, request: &Request) {
    error.message = format!(
        "predicate did not hold at the last poll (expected value: {:?}, match: {:?}, state: {:?}; value: {}, states: {:?})",
        request.string("value"),
        request.string("match"),
        request.string("state"),
        node.value.as_deref().unwrap_or("omitted"),
        node.states,
    );
}
fn state_matches(node: &Node, predicate: &str) -> bool {
    if predicate.is_empty() {
        true
    } else {
        let (name, wanted) = predicate
            .strip_prefix('!')
            .map_or((predicate, true), |p| (p, false));
        node.states.get(name) == Some(&wanted)
    }
}
