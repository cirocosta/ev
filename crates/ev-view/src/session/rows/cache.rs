//! What a transcript's rows work out once per call, so that layouts of
//! open turns need not work it out again.

use std::cell::RefCell;
use std::rc::Rc;

use rustc_hash::FxHashMap;

use crate::session::Key;
use crate::tools;

/// Tool cards built once per result, and the line counts of diffs not
/// built yet, which every layout of open turns needs again.
#[derive(Default)]
pub(in crate::session) struct ToolCache {
    // looked up for every call on each relayout of open turns: our own
    // keys need no SipHash.
    pub(super) views: RefCell<FxHashMap<(Key, bool, bool), Rc<ToolView>>>,
    pub(super) diff_lens: RefCell<FxHashMap<(Key, bool), usize>>,
    pub(super) failures: RefCell<FxHashMap<Key, bool>>,
    /// Whether each call's diff is within the session directory, worked
    /// out once: every layout of open turns asks again.
    pub(super) diff_inside: RefCell<FxHashMap<(Key, bool), bool>>,
    raw_focus: RefCell<FxHashMap<Key, gpui::FocusHandle>>,
}

impl ToolCache {
    pub(in crate::session) fn raw_focus(&self, key: Key, cx: &mut gpui::App) -> gpui::FocusHandle {
        self.raw_focus
            .borrow_mut()
            .entry(key)
            .or_insert_with(|| cx.focus_handle().tab_stop(true))
            .clone()
    }

    /// Completed calls never change; pending calls must not hide a later failure.
    pub(in crate::session) fn failed(&self, key: Key, tool: &ev_protocol::ToolCallItem) -> bool {
        if tool.result.is_none() {
            return false;
        }
        *self
            .failures
            .borrow_mut()
            .entry(key)
            .or_insert_with(|| tools::failed(&tool.call, tool.result.as_ref()))
    }

    /// Keeps only the entries of calls `keep` accepts.
    pub(in crate::session) fn retain(&self, mut keep: impl FnMut(&Key) -> bool) {
        self.failures.borrow_mut().retain(|key, _| keep(key));
        self.raw_focus.borrow_mut().retain(|key, _| keep(key));
        self.views.borrow_mut().retain(|(key, _, _), _| keep(key));
        self.diff_lens.borrow_mut().retain(|(key, _), _| keep(key));
        self.diff_inside
            .borrow_mut()
            .retain(|(key, _), _| keep(key));
    }

    pub(in crate::session) fn clear(&self) {
        self.failures.borrow_mut().clear();
        self.raw_focus.borrow_mut().clear();
        self.views.borrow_mut().clear();
        self.diff_lens.borrow_mut().clear();
        self.diff_inside.borrow_mut().clear();
    }
}

/// What a tool card shows, built once per result.
pub(in crate::session) struct ToolView {
    pub(in crate::session) status: tools::Status,
    pub(in crate::session) body: tools::Body,
    pub(in crate::session) tests: Option<tools::Tests>,
    pub machines: Option<Vec<tools::Machine>>,
    pub browser: Option<tools::BrowserSnapshot>,
    pub sessions: Option<tools::SessionResult>,
    /// The readable coordination summary, parsed once rather than per frame.
    pub coordination: Option<String>,
    pub mcp: Option<tools::mcp::Preview>,
}

/// Collapsed MCP cards keep only status; inspection is built on demand.
pub(in crate::session) fn tool_view(
    views: &ToolCache,
    key: Key,
    tool: &ev_protocol::ToolCallItem,
    details: bool,
) -> Rc<ToolView> {
    let result = tool.result.as_ref();
    let details = details || !tools::is_mcp(&tool.call);
    views
        .views
        .borrow_mut()
        .entry((key, result.is_some(), details))
        .or_insert_with(|| {
            Rc::new(ToolView {
                status: tools::status(&tool.call, result),
                body: if details {
                    tools::body(&tool.call, result)
                } else {
                    tools::Body::Text(String::new())
                },
                tests: tools::tests(&tool.call, result),
                machines: tools::machines(&tool.call, result),
                browser: tools::browser_snapshot(&tool.call, result),
                sessions: tools::session_result(&tool.call, result),
                coordination: tools::coordination_summary(&tool.call, result),
                mcp: tools::mcp::preview(&tool.call, result),
            })
        })
        .clone()
}
