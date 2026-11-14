//! The ordered store owns disk work; the window owns only safe local state.
use super::{Key, Root, workbench::Workbench};
use crate::{
    session::{LocalState, SessionView},
    workbench_store::{Draft, Restored, Store},
};
use ev_gui::{Context, Entity, EntityId, FocusHandle, Task, Window};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, sync::Arc, time::Duration};

#[cfg(test)]
#[path = "recovery_layout_tests.rs"]
mod recovery_layout_tests;
#[cfg(test)]
#[path = "recovery_lifecycle_tests.rs"]
mod recovery_lifecycle_tests;

#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
pub(super) struct Snapshot {
    pub(super) workbench: Workbench,
    #[cfg_attr(test, serde(serialize_with = "tests::stalling"))]
    pub(super) surfaces: Vec<(Key, LocalState)>,
}

#[derive(Default)]
pub(super) struct Persistence {
    store: Option<Arc<Store<Snapshot>>>,
    pub(super) status: Status,
    pending: BTreeMap<Key, (LocalState, String)>,
    conflicts: BTreeMap<Key, (LocalState, String)>,
    last: Option<(Snapshot, BTreeMap<String, String>)>,
    /// Ticks that copied every surface, which an idle window takes none of.
    #[cfg(test)]
    captures: usize,
    /// Threads that have waited on a flush for a save.
    #[cfg(test)]
    waiters: usize,
    quit: QuitState,
    /// Flushes this quit has waited on, which `QUIT_FLUSHES` bounds.
    quit_flushes: u8,
    /// Answers of Cancel, which retract a quit whose flush is still out.
    pub(super) quit_refusals: u64,
    generation: u64,
    pub(super) window: Option<ev_gui::AnyWindowHandle>,
    recoveries: Vec<std::path::PathBuf>,
    recovery_open: bool,
    recovery_opening: u64,
    recovery_focus: Option<RecoveryFocus>,
    recovery_generation: u64,
    discard_recovery: Option<std::path::PathBuf>,
    timer: Option<Task<()>>,
    flushing: bool,
}

// an opening owns presentation, independently of list refreshes and recovered data.
struct RecoveryFocus {
    opening: u64,
    handle: FocusHandle,
    prior: Option<FocusHandle>,
    content: Option<EntityId>,
}

#[derive(Default)]
pub(super) enum Status {
    Loading,
    #[default]
    Ready,
    Unavailable,
}
#[derive(Default)]
enum QuitState {
    #[default]
    Idle,
    Pending,
    Ready,
}
impl Persistence {
    /// Settles the quit save of `generation`, unless a newer one owns it.
    fn acknowledge_quit(&mut self, generation: u64, quit: QuitState) -> bool {
        if generation != self.generation {
            return false;
        }
        self.quit = quit;
        true
    }

    /// A refused quit starts over: its flushes say nothing about the next.
    pub(super) fn refuse_quit(&mut self) {
        self.quit_flushes = 0;
    }

    pub(super) fn loading(&self) -> bool {
        matches!(self.status, Status::Loading)
    }
}

/// How many flushes a quit chases a changing workbench through before it asks.
const QUIT_FLUSHES: u8 = 8;

type LoadedWorkbench = (
    Arc<Store<Snapshot>>,
    Option<Restored<Snapshot>>,
    Vec<std::path::PathBuf>,
);

impl Root {
    pub(super) fn load_workbench(&mut self, cx: &mut Context<Self>) {
        self.persistence.status = Status::Loading;
        let Some(directory) = crate::record::path("view-workbench") else {
            self.persistence.status = Status::Ready;
            return;
        };
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let store = Store::<Snapshot>::open(directory)?;
                    let restored = store.load()?;
                    let recoveries = store.recovery_files()?;
                    Ok::<_, std::io::Error>((Arc::new(store), restored, recoveries))
                })
                .await;
            let _ = this.update(cx, |root, cx| root.finish_workbench_load(result, cx));
        })
        .detach();
    }

    fn finish_workbench_load(
        &mut self,
        result: std::io::Result<LoadedWorkbench>,
        cx: &mut Context<Self>,
    ) {
        self.persistence.status = Status::Ready;
        match result {
            Ok((store, restored, recoveries)) => {
                self.persistence.recoveries = recoveries;
                if let Some(restored) = restored {
                    self.restore_record(restored, cx);
                }
                self.persistence.store = Some(store);
                self.start_workbench_writer(cx);
            }
            Err(error) => {
                self.persistence.status = Status::Unavailable;
                self.report("failed", "Workbench restoration unavailable", format!("{error}. Preserve the workbench record and recover drafts before resetting it."), cx);
            }
        }
        cx.notify();
    }

    pub(super) fn restore_record(&mut self, restored: Restored<Snapshot>, cx: &mut Context<Self>) {
        let Restored {
            mut state,
            mut drafts,
        } = restored;
        state.workbench.validate();
        let untouched = self.tabs.is_empty();
        for (key, local) in state.surfaces {
            let draft = drafts.remove(&serde_json::to_string(&key).unwrap_or_default());
            self.restore_saved_surface(key, local, draft, cx);
        }
        for (encoded, draft) in drafts {
            match serde_json::from_str::<Key>(&encoded) {
                Ok(key) => self.restore_saved_surface(key, LocalState::default(), Some(draft), cx),
                Err(error) => {
                    self.persistence.status = Status::Unavailable;
                    self.report(
                        "failed",
                        "Saved draft identity unreadable",
                        error.to_string(),
                        cx,
                    );
                }
            }
        }
        if !untouched {
            return;
        }
        self.workbench = state.workbench;
        self.tabs = self.workbench.references();
        self.rebind_workbench(cx);
        if let Some(key) = self.workbench.focused_session().cloned()
            && let Some(client) = self.client_for(&key.0)
        {
            self.select(&key, &client, cx);
        }
    }

    fn restore_saved_surface(
        &mut self,
        key: Key,
        local: LocalState,
        draft: Option<Draft>,
        cx: &mut Context<Self>,
    ) {
        let text = match draft {
            Some(Draft::Inline(text)) => text,
            Some(Draft::Recovery(path)) => {
                self.report("failed", "Oversized draft needs recovery", format!("Recover {} through File > Recovery Drafts. It was not truncated or submitted.", path.display()), cx);
                String::new()
            }
            None => String::new(),
        };
        let Some(view) = self.retained.get(&key).cloned() else {
            self.persistence.pending.insert(key, (local, text));
            return;
        };
        if view.read(cx).has_local_work(cx) {
            self.persistence.conflicts.insert(key, (local, text));
            self.persistence.status = Status::Unavailable;
            self.report("failed", "Saved draft needs recovery", "This session already has local edits. Open Recovery Drafts to merge saved text explicitly. The existing workbench record remains unchanged.", cx);
        } else {
            view.update(cx, |view, cx| view.restore_local(local, &text, cx));
        }
    }

    pub(super) fn restore_surface(
        &mut self,
        key: &Key,
        view: &Entity<SessionView>,
        cx: &mut Context<Self>,
    ) {
        if let Some((local, text)) = self.persistence.pending.remove(key) {
            view.update(cx, |view, cx| view.restore_local(local, &text, cx));
        }
    }

    pub(super) fn rebind_workbench(&mut self, cx: &mut Context<Self>) {
        let keys = self.workbench.references();
        for key in keys {
            // a bound tab needs nothing from a listing: binding it again
            // refetches its services and redraws it every few seconds.
            if self.session_events.contains_key(&key) {
                continue;
            }
            if let Some(client) = self.client_for(&key.0) {
                self.ensure_tab(key, &client, cx);
            }
        }
        self.bind_restored_terminals(cx);
        self.bind_context_docks(cx);
        if self.selected.is_none()
            && self.page.is_none()
            && let Some(surface) = self.workbench.focused.clone()
            && let Some(client) = self.client_for(&surface.owner().0)
        {
            match surface {
                super::workbench::Surface::Session(key) => self.select(&key, &client, cx),
                super::workbench::Surface::Terminal { .. }
                | super::workbench::Surface::Changes { .. } => self.activate_surface(&surface, cx),
                super::workbench::Surface::File { .. } => {}
            }
        }
    }

    pub(super) fn bind_context_docks(&self, cx: &mut Context<Self>) {
        for (key, view) in &self.retained {
            let target = self.dock_target(key).cloned();
            view.update(cx, |view, cx| view.set_context_dock(target, cx));
        }
    }

    /// The retained view docked beside `key`'s, if any.
    pub(super) fn dock_target(&self, key: &Key) -> Option<&ev_gui::Entity<SessionView>> {
        self.workbench
            .groups
            .iter()
            .find(|group| &group.owner == key)
            .and_then(|group| group.dock.as_ref())
            .and_then(|target| self.retained.get(target))
    }

    /// Arms one save for a change that may have just happened, within the
    /// 750 ms bound. The tick waits for an update after its own, so an idle
    /// window has no timer.
    fn start_workbench_writer(&mut self, cx: &mut Context<Self>) {
        self.persistence.timer = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(750))
                .await;
            let _ = this.update(cx, |root, cx| {
                if let Some(ticking) = root.persistence.timer.take() {
                    ticking.detach();
                }
                root.save_workbench(cx);
                let root = cx.weak_entity();
                cx.on_next_update(move |cx| {
                    let _ = root.update(cx, Self::start_workbench_writer);
                });
            });
        }));
    }

    /// An uncertain close must remain recoverable even if the viewer quits.
    pub(super) fn saved_workbench(&self) -> Workbench {
        let mut saved = self.workbench.session_projection();
        let mut closing: Vec<_> = self.closing_terminals.iter().collect();
        closing.sort_unstable();
        for (owner, id) in closing {
            saved.ensure(super::workbench::Surface::Terminal {
                owner: owner.clone(),
                id: id.clone(),
            });
        }
        saved
    }

    pub(super) fn save_workbench(&mut self, cx: &mut Context<Self>) {
        if matches!(self.persistence.status, Status::Unavailable) {
            return;
        }
        let Some(store) = self.persistence.store.clone() else {
            return;
        };
        match store.poll() {
            Some(Ok(())) => self.refresh_recoveries(cx),
            Some(Err(error)) => {
                self.persistence.status = Status::Unavailable;
                self.report("failed", "Workbench save failed", error, cx);
                return;
            }
            None => (),
        }
        #[cfg(test)]
        {
            self.persistence.captures += 1;
        }
        let mut state = Snapshot {
            workbench: self.saved_workbench(),
            surfaces: Vec::new(),
        };
        let mut drafts = BTreeMap::new();
        for (key, view) in &self.retained {
            let (local, text) = view.read(cx).capture_local(cx);
            state.surfaces.push((key.clone(), local));
            drafts.insert(serde_json::to_string(key).unwrap_or_default(), text);
        }
        for (key, (local, text)) in &self.persistence.pending {
            state.surfaces.push((key.clone(), local.clone()));
            drafts.insert(serde_json::to_string(key).unwrap_or_default(), text.clone());
        }
        state.surfaces.sort_by(|a, b| a.0.cmp(&b.0));
        if self
            .persistence
            .last
            .as_ref()
            .is_some_and(|(last_state, last_drafts)| last_state == &state && last_drafts == &drafts)
        {
            return;
        }
        self.persistence.quit = QuitState::Idle;
        self.persistence.generation += 1;
        self.persistence.last = Some((state.clone(), drafts.clone()));
        if let Err(error) = store.save(state, drafts) {
            self.persistence.status = Status::Unavailable;
            self.report("failed", "Workbench save failed", error.to_string(), cx);
            return;
        }
        self.wake_after_writes(store, cx);
    }

    /// Wakes the next tick to poll what the store made of the saves so far,
    /// as nothing else does. The wait blocks a thread for as long as the disk
    /// stalls, so saves meanwhile share it.
    fn wake_after_writes(&mut self, store: Arc<Store<Snapshot>>, cx: &mut Context<Self>) {
        if self.persistence.flushing {
            return;
        }
        self.persistence.flushing = true;
        #[cfg(test)]
        {
            self.persistence.waiters += 1;
        }
        let generation = self.persistence.generation;
        cx.spawn(async move |this, cx| {
            let flushed = store.clone();
            let flush = cx
                .background_executor()
                .spawn(async move { flushed.flush() });
            let _ = flush.await;
            let _ = this.update(cx, |root, cx| {
                root.persistence.flushing = false;
                // the worker may have taken this barrier before a later save.
                if root.persistence.generation != generation {
                    root.wake_after_writes(store, cx);
                }
            });
        })
        .detach();
    }

    fn refresh_recoveries(&mut self, cx: &mut Context<Self>) {
        let Some(store) = self.persistence.store.clone() else {
            return;
        };
        self.persistence.recovery_generation += 1;
        let generation = self.persistence.recovery_generation;
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { store.recovery_files() })
                .await;
            let _ = this.update(cx, |root, cx| {
                if generation == root.persistence.recovery_generation
                    && let Ok(paths) = result
                {
                    root.persistence.recoveries = paths;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(super) fn recovery_open(&self) -> bool {
        self.persistence.recovery_open
    }

    fn recovery_other_modal(&self, cx: &ev_gui::App) -> bool {
        self.settings.visible
            || self.connection.is_some()
            || self.connection_wanted.is_some()
            || self.deletion.is_some()
            || self.archive_review_visible(cx)
            || !matches!(self.palette, super::palette::State::Closed)
    }

    pub(super) fn show_recovery_drafts(&mut self, cx: &mut Context<Self>) {
        if self.recovery_open() {
            self.persistence.recovery_open = false;
        } else {
            if self.recovery_other_modal(cx) {
                return;
            }
            self.persistence.recovery_opening += 1;
            self.persistence.recovery_open = true;
            self.composer_focus = None;
            self.menu = None;
            self.connection_selection = None;
            self.hide_card(cx);
            self.refresh_recoveries(cx);
            self.refresh_fork_intents(cx);
        }
        self.persistence.discard_recovery = None;
        cx.notify();
    }

    pub(super) fn prepare_recovery(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.recovery_open() {
            self.prepare_fork_recovery(cx);
            self.dismiss_file_path_menu(window, cx);
            self.composer_focus = None;
            if self
                .persistence
                .recovery_focus
                .as_ref()
                .is_none_or(|focus| focus.opening != self.persistence.recovery_opening)
            {
                let handle = cx.focus_handle();
                self.persistence.recovery_focus = Some(RecoveryFocus {
                    opening: self.persistence.recovery_opening,
                    prior: window.focused(cx),
                    content: self.content_id(),
                    handle: handle.clone(),
                });
                window.focus(&handle);
            }
        } else if let Some(focus) = self.persistence.recovery_focus.take() {
            // check the previous frame's distinct Root ancestor before unmounting.
            if focus.opening != self.persistence.recovery_opening
                || !focus.handle.contains_focused(window, cx)
                || self.recovery_other_modal(cx)
            {
                return;
            }
            if focus.content == self.content_id()
                && let Some(prior) = focus
                    .prior
                    .filter(|prior| self.focus.contains(prior, window))
            {
                window.focus(&prior);
            } else {
                window.focus(&self.focus);
                self.focus_composer(cx);
            }
        }
    }

    fn finish_recovery(&mut self, key: &Key, opening: u64, cx: &mut Context<Self>) {
        let Some(window) = self.persistence.window else {
            return;
        };
        let root = cx.weak_entity();
        let key = key.clone();
        // data already succeeded; only presentation waits for actual window ownership.
        cx.defer(move |cx| {
            let _ = window.update(cx, |_, window, cx| {
                let _ = root.update(cx, |root, cx| {
                    if !root.recovery_open()
                        || opening != root.persistence.recovery_opening
                        || root.recovery_other_modal(cx)
                        || root
                            .persistence
                            .recovery_focus
                            .as_ref()
                            .is_none_or(|focus| {
                                focus.opening != opening
                                    || !focus.handle.contains_focused(window, cx)
                            })
                    {
                        return;
                    }
                    root.persistence.recovery_open = false;
                    root.persistence.recovery_focus = None;
                    root.persistence.discard_recovery = None;
                    root.select_tab(&key, cx);
                    root.focus_composer(cx);
                });
            });
        });
    }

    pub(super) fn recovery_key(
        &mut self,
        event: &ev_gui::KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.keystroke.key == "escape" && !event.keystroke.modifiers.modified() {
            self.show_recovery_drafts(cx);
        } else if event.keystroke.key == "tab"
            && !event.keystroke.modifiers.control
            && !event.keystroke.modifiers.platform
            && !event.keystroke.modifiers.alt
        {
            self.tab_recovery_action(event.keystroke.modifiers.shift, window, cx);
        } else if matches!(event.keystroke.key.as_str(), "enter" | "space")
            && !event.keystroke.modifiers.modified()
            && self.recovery_action_is_focused(window)
        {
            // only modal-owned actions may receive confirmation keys.
            return;
        }
        window.prevent_default();
        cx.stop_propagation();
    }

    pub(super) fn recovery_panel(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<ev_gui::AnyElement> {
        use ev_gui::{IntoElement, ParentElement, Styled, div, prelude::*, px};
        if !self.persistence.recovery_open {
            return None;
        }
        let width = (window.viewport_size().width - px(32.)).clamp(px(0.), px(720.));
        let rows = self.recovery_file_rows((width - px(32.)).max(px(0.)), cx);
        let local_rows = self.recovery_local_rows(cx);
        Some(
            div()
                .id("recovery-drafts")
                .debug_selector(|| "recovery-drafts".into())
                .track_focus(&self.persistence.recovery_focus.as_ref().unwrap().handle)
                .absolute()
                .inset_0()
                .occlude()
                .on_mouse_down(
                    ev_gui::MouseButton::Left,
                    cx.listener(|root, _, window, cx| {
                        if let Some(focus) = &root.persistence.recovery_focus {
                            window.focus(&focus.handle);
                        }
                        cx.stop_propagation();
                    }),
                )
                .on_scroll_wheel(|_, _, cx| cx.stop_propagation())
                .flex()
                .justify_center()
                .items_center()
                .bg(ev_gui::hsla(0., 0., 0., 0.3))
                .child(
                    div()
                        .w(width)
                        .max_h((window.viewport_size().height - px(32.)).clamp(px(0.), px(500.)))
                        .flex()
                        .flex_col()
                        .overflow_hidden()
                        .p_4()
                        .bg(crate::theme::panel())
                        .text_color(crate::theme::text())
                        .rounded_lg()
                        .child(
                            div()
                                .debug_selector(|| "recovery-title".into())
                                .flex_none()
                                .text_lg()
                                .child("Recovery drafts"),
                        )
                        .child(
                            div()
                                .id("recovery-body")
                                .debug_selector(|| "recovery-body".into())
                                .min_h_0()
                                .flex()
                                .flex_col()
                                .overflow_y_scroll()
                                .children(rows)
                                .children(local_rows)
                                .children(self.fork_recovery_rows(cx)),
                        )
                        .child(
                            div()
                                .id("close-recovery")
                                .debug_selector(|| "close-recovery".into())
                                .track_focus(&self.recovery_action_focus("close"))
                                .tab_index(0)
                                .focus(|button| button.bg(crate::theme::hover()))
                                .flex_none()
                                .cursor_pointer()
                                .child("Close")
                                .on_key_down(cx.listener(|root, event, window, cx| {
                                    root.arm_recovery_action("close", event, window, cx);
                                }))
                                .on_key_up(cx.listener(|root, event, window, cx| {
                                    root.activate_recovery_action("close", event, window, cx);
                                }))
                                .on_click(
                                    cx.listener(|root, _, _, cx| root.show_recovery_drafts(cx)),
                                ),
                        ),
                )
                .into_any_element(),
        )
    }

    fn recovery_local_rows(&self, cx: &mut Context<Self>) -> Vec<ev_gui::AnyElement> {
        use ev_gui::{ParentElement, Styled, div, prelude::*};
        let mut local: Vec<Key> = self
            .persistence
            .pending
            .iter()
            .filter(|(_, (_, text))| !text.is_empty())
            .map(|(key, _)| key.clone())
            .collect();
        local.extend(self.persistence.conflicts.keys().cloned());
        local.extend(
            self.retained
                .iter()
                .filter(|(key, view)| {
                    !self.workbench.visible(key) && view.read(cx).has_local_work(cx)
                })
                .map(|(key, _)| key.clone()),
        );
        local.sort();
        local.dedup();
        local
            .into_iter()
            .map(|key| {
                let recover = key.clone();
                let selector = format!("recover-local-{}", key.1);
                div()
                    .id(crate::cards::hashed("recover-local", &key))
                    .debug_selector(move || selector.clone())
                    .flex_none()
                    .w_full()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_normal()
                    .py_2()
                    .cursor_pointer()
                    .child(format!("Recover unsent draft: {} on {}", key.1, key.0))
                    .on_click(
                        cx.listener(move |root, _, _, cx| root.recover_saved_draft(&recover, cx)),
                    )
            })
            .map(ev_gui::IntoElement::into_any_element)
            .collect()
    }

    fn recovery_file_rows(
        &self,
        width: ev_gui::Pixels,
        cx: &mut Context<Self>,
    ) -> Vec<ev_gui::AnyElement> {
        use ev_gui::{ParentElement, Styled, div, prelude::*};
        self.persistence
            .recoveries
            .iter()
            .map(|path| {
                let recover = path.clone();
                let discard = path.clone();
                let recover_selector = format!(
                    "recover-file-{}",
                    path.file_name().unwrap_or_default().to_string_lossy()
                );
                let discard_selector = format!(
                    "discard-file-{}",
                    path.file_name().unwrap_or_default().to_string_lossy()
                );
                div()
                    .flex()
                    .flex_none()
                    .w_full()
                    .min_w_0()
                    .flex_wrap()
                    .gap_3()
                    .py_2()
                    .child(
                        div().min_w_0().flex_1().truncate().child(
                            path.file_name()
                                .unwrap_or_default()
                                .to_string_lossy()
                                .to_string(),
                        ),
                    )
                    .child(
                        div()
                            .id(crate::cards::hashed("recover-draft", path))
                            .debug_selector(move || recover_selector.clone())
                            .flex_none()
                            .max_w(width)
                            .whitespace_normal()
                            .cursor_pointer()
                            .child("Recover into composer")
                            .on_click(cx.listener(move |root, _, _, cx| {
                                root.recover_draft(&recover, false, cx);
                            })),
                    )
                    .child(
                        div()
                            .id(crate::cards::hashed("discard-recovery", path))
                            .debug_selector(move || discard_selector.clone())
                            .flex_none()
                            .max_w(width)
                            .whitespace_normal()
                            .cursor_pointer()
                            .child(
                                if self.persistence.discard_recovery.as_ref() == Some(path) {
                                    "Confirm discard"
                                } else {
                                    "Discard"
                                },
                            )
                            .on_click(cx.listener(move |root, _, _, cx| {
                                if root.persistence.discard_recovery.as_ref() == Some(&discard) {
                                    root.recover_draft(&discard, true, cx);
                                } else {
                                    root.persistence.discard_recovery = Some(discard.clone());
                                    cx.notify();
                                }
                            })),
                    )
            })
            .map(ev_gui::IntoElement::into_any_element)
            .collect()
    }

    fn recover_saved_draft(&mut self, key: &Key, cx: &mut Context<Self>) {
        let Some(client) = self.client_for(&key.0) else {
            self.report("failed", "Machine unavailable", "Reconnect this machine before recovering its draft. The saved text remains available.", cx);
            return;
        };
        let view = self.ensure_tab(key.clone(), &client, cx);
        if let Some((local, text)) = self.persistence.conflicts.remove(key) {
            view.update(cx, |view, cx| view.merge_recovered_local(&local, &text, cx));
        }
        if self.persistence.conflicts.is_empty() {
            self.persistence.status = Status::Ready;
        }
        self.finish_recovery(key, self.persistence.recovery_opening, cx);
        cx.notify();
    }

    fn recover_draft(&mut self, path: &std::path::Path, discard: bool, cx: &mut Context<Self>) {
        let Some(store) = self.persistence.store.clone() else {
            return;
        };
        let path = path.to_path_buf();
        let target = path.clone();
        let opening = self.persistence.recovery_opening;
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    if discard {
                        store.remove_recovery(&target).map(|()| None)
                    } else {
                        store.read_recovery(&target).map(Some)
                    }
                })
                .await;
            let _ = this.update(cx, |root, cx| {
                root.finish_draft_read(path, opening, result, cx);
            });
        })
        .detach();
    }

    fn finish_draft_read(
        &mut self,
        path: std::path::PathBuf,
        opening: u64,
        result: std::io::Result<Option<(String, String)>>,
        cx: &mut Context<Self>,
    ) {
        match result {
            Ok(None) => {
                self.persistence.recovery_generation += 1;
                self.persistence.recoveries.retain(|p| p != &path);
                if self.recovery_open()
                    && opening == self.persistence.recovery_opening
                    && self.persistence.discard_recovery.as_ref() == Some(&path)
                {
                    self.persistence.discard_recovery = None;
                }
            }
            Ok(Some((encoded, text))) => match serde_json::from_str::<Key>(&encoded) {
                Ok(key) => {
                    if let Some(store) = &self.persistence.store {
                        store.claim_recovery(encoded, text.clone(), path);
                    }
                    // successful data work survives dismissal, but its opening alone owns focus.
                    if let Some(client) = self.client_for(&key.0) {
                        let view = self.ensure_tab(key.clone(), &client, cx);
                        view.update(cx, |view, cx| view.recover_text(&text, cx));
                        self.finish_recovery(&key, opening, cx);
                    } else {
                        self.persistence
                            .pending
                            .entry(key)
                            .or_default()
                            .1
                            .push_str(&text);
                        self.report("info", "Draft recovered locally", "The machine is unavailable. The text is retained until its session can reopen.", cx);
                    }
                }
                Err(error) => {
                    self.report("failed", "Recovery key unreadable", error.to_string(), cx);
                }
            },
            Err(error) => self.report("failed", "Draft recovery failed", error.to_string(), cx),
        }
        cx.notify();
    }

    pub(super) fn workbench_keep_open(
        &mut self,
        close_window: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        self.save_workbench(cx);
        let has_work = self
            .retained
            .values()
            .any(|view| view.read(cx).has_local_work(cx))
            || self
                .persistence
                .pending
                .values()
                .any(|(_, text)| !text.is_empty());
        if matches!(self.persistence.status, Status::Unavailable)
            || self.persistence.store.is_none()
        {
            if has_work {
                self.confirm_exit(close_window, "Workbench restoration is unavailable. Unsent text and attachments could not be saved.", cx);
            }
            return has_work;
        }
        if matches!(self.persistence.quit, QuitState::Ready) {
            return false;
        }
        if matches!(self.persistence.quit, QuitState::Pending) {
            return true;
        }
        // an active stream can outrun every flush, and a slow disk gives it time.
        if self.persistence.quit_flushes == QUIT_FLUSHES {
            self.persistence.quit_flushes = 0;
            self.confirm_exit(
                close_window,
                "The workbench kept changing while it saved",
                cx,
            );
            return true;
        }
        self.persistence.quit_flushes += 1;
        self.persistence.quit = QuitState::Pending;
        let store = self.persistence.store.as_ref().unwrap().clone();
        let generation = self.persistence.generation;
        let refusals = self.persistence.quit_refusals;
        let window = self.persistence.window;
        let weak_root = cx.weak_entity();
        cx.spawn(async move |this, cx| {
            let mut result = cx
                .background_executor()
                .spawn(async move { store.flush() })
                .await;
            let _ = this.update(cx, |root, cx| {
                let quit = if result.is_ok() {
                    QuitState::Ready
                } else {
                    QuitState::Idle
                };
                if !root.persistence.acknowledge_quit(generation, quit) {
                    // a newer press owns the quit, or a tick saved past this
                    // flush and nobody will press again: go round for it.
                    if !matches!(root.persistence.quit, QuitState::Idle)
                        || root.persistence.quit_refusals != refusals
                    {
                        return;
                    }
                    result = Ok(());
                }
                match result {
                    Ok(()) => {
                        cx.defer(move |cx| {
                            if close_window {
                                if let Some(handle) = window {
                                    let _ = handle.update(cx, |_, window, cx| {
                                        if weak_root
                                            .update(cx, |root, cx| !root.keep_window_open(true, cx))
                                            .unwrap_or(true)
                                        {
                                            window.remove_window();
                                        }
                                    });
                                }
                            } else {
                                crate::settings::quit(cx);
                            }
                        });
                    }
                    Err(error) => {
                        root.persistence.status = Status::Unavailable;
                        root.confirm_exit(
                            close_window,
                            &format!("Workbench save failed: {error}"),
                            cx,
                        );
                    }
                }
            });
        })
        .detach();
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{attention::Seen, root::fixture};
    use ev_gui::{AppContext as _, TestAppContext};

    #[test]
    fn workbench_load_secondary_with_recoveries_is_quiet() {
        let mut cx = TestAppContext::single();
        let directory = std::env::temp_dir().join(format!(
            "ev-secondary-workbench-{}",
            ev_client::new_input_id()
        ));
        let primary = Store::<Snapshot>::open(directory.clone()).unwrap();
        let key: Key = ("mac".into(), format!("{:032x}", 5));
        primary
            .save(
                Snapshot::default(),
                BTreeMap::from([(serde_json::to_string(&key).unwrap(), "saved draft".into())]),
            )
            .unwrap();
        primary.flush().unwrap();
        let secondary = Arc::new(Store::<Snapshot>::open(directory.clone()).unwrap());
        secondary
            .save(
                Snapshot::default(),
                BTreeMap::from([(
                    serde_json::to_string(&key).unwrap(),
                    "recovery draft".into(),
                )]),
            )
            .unwrap();
        secondary.flush().unwrap();
        let restored = secondary.load().unwrap();
        let recoveries = secondary.recovery_files().unwrap();
        assert_eq!(recoveries.len(), 1);
        let root = cx.new(|cx| {
            let mut root = fixture::root(Seen::new(fixture::at(150)), cx);
            root.finish_workbench_load(Ok((secondary.clone(), restored, recoveries)), cx);
            root
        });
        root.read_with(&cx, |root, cx| {
            assert!(matches!(root.persistence.status, Status::Ready));
            assert!(root.persistence.timer.is_some());
            assert_eq!(root.persistence.pending[&key].1, "saved draft");
            assert_eq!(root.persistence.recoveries.len(), 1);
            let inbox = root.inbox.read(cx);
            assert_eq!(inbox.all().count(), 0);
            assert_eq!(inbox.unread(), 0);
        });
        drop(root);
        drop(secondary);
        drop(primary);
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn workbench_load_secondary_read_errors_remain_actionable() {
        for corrupt in [true, false] {
            let mut cx = TestAppContext::single();
            let directory = std::env::temp_dir().join(format!(
                "ev-unreadable-workbench-{}",
                ev_client::new_input_id()
            ));
            let primary = Store::<Snapshot>::open(directory.clone()).unwrap();
            let path = directory.join("workbench.json");
            if corrupt {
                std::fs::write(&path, b"not json").unwrap();
            } else {
                std::fs::create_dir(&path).unwrap();
            }
            let secondary = Store::<Snapshot>::open(directory.clone()).unwrap();
            let error = secondary.load().err().expect("record must be unreadable");
            let detail = error.to_string();
            let root = cx.new(|cx| {
                let mut root = fixture::root(Seen::new(fixture::at(150)), cx);
                root.finish_workbench_load(Err(error), cx);
                root
            });
            root.read_with(&cx, |root, cx| {
                assert!(matches!(root.persistence.status, Status::Unavailable));
                assert!(root.persistence.store.is_none());
                assert!(root.persistence.timer.is_none());
                let inbox = root.inbox.read(cx);
                let notices = inbox.all().collect::<Vec<_>>();
                assert_eq!(notices.len(), 1);
                let (_, notice) = notices[0];
                assert_eq!(notice.kind, "failed");
                assert_eq!(notice.title, "Workbench restoration unavailable");
                assert!(notice.detail.contains(&detail));
                assert!(notice.detail.contains("recover drafts before resetting"));
                assert_eq!(inbox.unread(), 1);
            });
            drop(root);
            drop(secondary);
            drop(primary);
            std::fs::remove_dir_all(directory).unwrap();
        }
    }

    #[test]
    fn independent_fork_recovery_survives_a_corrupt_workbench_without_open_tabs() {
        let mut cx = TestAppContext::single();
        let base = std::env::temp_dir().join(format!(
            "ev-fork-corrupt-workbench-{}",
            ev_client::new_input_id()
        ));
        let workbench = base.join("workbench");
        let intents = base.join("intents");
        let store = Store::<Snapshot>::open(workbench.clone()).unwrap();
        std::fs::write(workbench.join("workbench.json"), b"not json").unwrap();
        let error = store
            .load()
            .err()
            .expect("real workbench loading must fail");
        let saved = crate::fork_intents::Intent::new(
            "mac".into(),
            format!("{:032x}", 5),
            7,
            ev_client::new_input_id(),
            Some(ev_client::new_input_id()),
            "frozen prompt".into(),
        );
        drop(crate::fork_intents::Attempt::begin(&intents, &saved).unwrap());
        let root = cx.new(|cx| {
            let mut root = fixture::root(Seen::new(fixture::at(150)), cx);
            root.fork_recovery.directory = Some(intents.clone());
            root.finish_workbench_load(Err(error), cx);
            root.refresh_fork_intents(cx);
            root
        });
        cx.run_until_parked();
        root.update(&mut cx, |root, cx| {
            assert!(matches!(root.persistence.status, Status::Unavailable));
            assert_eq!(root.tabs, [] as [Key; 0]);
            assert!(root.session.is_none());
            root.prepare_fork_recovery(cx);
            assert_eq!(root.fork_recovery_rows(cx).len(), 1);
        });
        assert_eq!(
            crate::fork_intents::discover(&intents).unwrap().0,
            vec![saved]
        );
        drop(store);
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn successful_writes_refresh_current_recovery_visibility() {
        let mut cx = TestAppContext::single();
        let directory = std::env::temp_dir().join(format!(
            "ev-recovery-index-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let store = Arc::new(Store::<Snapshot>::open(directory).unwrap());
        let root = cx.new(|cx| {
            let mut root = fixture::root(Seen::new(fixture::at(150)), cx);
            root.persistence.store = Some(store.clone());
            root
        });
        let key = ("mac".into(), format!("{:032x}", 5));
        root.update(&mut cx, |root, cx| {
            root.persistence
                .pending
                .insert(key.clone(), (LocalState::default(), "x".repeat(65537)));
            root.save_workbench(cx);
        });
        store.flush().unwrap();
        root.update(&mut cx, Root::save_workbench);
        cx.run_until_parked();
        root.read_with(&cx, |root, _| {
            assert_eq!(root.persistence.recoveries.len(), 1);
        });
        root.update(&mut cx, |root, cx| {
            root.persistence.pending.get_mut(&key).unwrap().1.clear();
            root.save_workbench(cx);
        });
        store.flush().unwrap();
        root.update(&mut cx, Root::save_workbench);
        cx.run_until_parked();
        root.read_with(&cx, |root, _| {
            assert_eq!(root.persistence.recoveries.len(), 0);
        });
    }

    #[ev_gui::test]
    fn unavailable_restoration_offers_cancel_and_quit_anyway(cx: &mut TestAppContext) {
        let (root, cx) = cx.add_window_view(|window, cx| {
            let mut root = fixture::root(Seen::new(fixture::at(150)), cx);
            root.watch_window(window, cx);
            root.persistence.status = Status::Unavailable;
            root.persistence.pending.insert(
                ("mac".into(), format!("{:032x}", 5)),
                (LocalState::default(), "unsent message".into()),
            );
            root
        });
        cx.run_until_parked();
        let window = cx.update(|window, _| window.window_handle());
        root.update(cx, |root, cx| assert!(root.keep_window_open(true, cx)));
        cx.run_until_parked();
        assert!(cx.has_pending_prompt());
        cx.simulate_prompt_answer("Cancel");
        cx.run_until_parked();
        assert!(window.update(cx, |_, _, _| ()).is_ok());
        root.read_with(cx, |root, _| {
            assert_eq!(
                root.persistence.pending.values().next().unwrap().1,
                "unsent message"
            );
        });
        root.update(cx, |root, cx| assert!(root.keep_window_open(true, cx)));
        cx.run_until_parked();
        assert!(cx.has_pending_prompt());
        cx.simulate_prompt_answer("Quit Anyway");
        cx.run_until_parked();
        assert!(window.update(cx, |_, _, _| ()).is_err());
    }

    #[ev_gui::test]
    fn quit_confirmation_is_cancelable_and_not_duplicated(cx: &mut TestAppContext) {
        let (root, cx) = cx.add_window_view(|window, cx| {
            let mut root = fixture::root(Seen::new(fixture::at(150)), cx);
            root.watch_window(window, cx);
            root.persistence.status = Status::Unavailable;
            root.persistence.pending.insert(
                ("mac".into(), format!("{:032x}", 5)),
                (LocalState::default(), "unsent message".into()),
            );
            root
        });
        cx.run_until_parked();
        for _ in 0..2 {
            root.update(cx, |root, cx| assert!(root.keep_window_open(false, cx)));
            cx.run_until_parked();
        }
        let (message, detail) = cx.pending_prompt().unwrap();
        assert_eq!(message, "Quit anyway?");
        assert!(detail.contains("Unsaved local edits may be lost"));
        assert!(detail.contains("Server sessions will continue running"));
        cx.simulate_prompt_answer("Cancel");
        cx.run_until_parked();
        assert!(!cx.has_pending_prompt());
        root.read_with(cx, |root, _| assert!(root.exit_prompt.is_none()));
    }

    /// A window with a long transcript in a store of its own, past the first
    /// save and the ticks that follow it.
    fn settled_window<'a>(
        directory: &std::path::Path,
        cx: &'a mut TestAppContext,
    ) -> (
        Entity<Root>,
        Arc<Store<Snapshot>>,
        Key,
        &'a mut ev_gui::VisualTestContext,
    ) {
        let store = Arc::new(Store::<Snapshot>::open(directory.to_path_buf()).unwrap());
        let key: Key = ("mac".into(), format!("{:032x}", 5));
        let (events, feed) = async_channel::unbounded();
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../ev-protocol/tests/fixtures/multiturn.jsonl"
        );
        for line in std::fs::read_to_string(path).unwrap().lines() {
            let event = serde_json::from_str(line).unwrap();
            let signal = ev_client::Signal::Event(Box::new(event));
            events
                .try_send(crate::feed::Followed::Signal(signal))
                .unwrap();
        }
        let (loaded, opened) = (store.clone(), key.clone());
        let (root, cx) = cx.add_window_view(move |_, cx| {
            let mut root = fixture::root(Seen::new(fixture::at(150)), cx);
            root.finish_workbench_load(Ok((loaded, None, Vec::new())), cx);
            let view = cx.new(|cx| {
                SessionView::with_feed(
                    opened.0.clone(),
                    opened.1.clone(),
                    crate::bench_client(),
                    root.clients.clone(),
                    feed,
                    cx,
                )
            });
            root.workbench.ensure(&opened);
            root.retained.insert(opened.clone(), view.clone());
            root.selected = Some(opened);
            root.session = Some(view);
            root
        });
        drop(events);
        cx.simulate_resize(ev_gui::size(ev_gui::px(1000.), ev_gui::px(260.)));
        cx.run_until_parked();
        for _ in 0..8 {
            tick(cx);
            store.flush().unwrap();
        }
        (root, store, key, cx)
    }

    fn tick(cx: &mut TestAppContext) {
        cx.executor().advance_clock(Duration::from_millis(750));
        cx.run_until_parked();
    }

    #[ev_gui::test]
    fn an_idle_window_arms_no_tick_and_takes_no_capture(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        let (root, store, key, cx) = settled_window(directory.path(), cx);
        let captures = |cx: &mut ev_gui::VisualTestContext| {
            root.read_with(cx, |root, _| root.persistence.captures)
        };
        let settled = captures(cx);
        assert!(settled > 0, "the first tick writes the record");
        for _ in 0..40 {
            tick(cx);
        }
        assert_eq!(captures(cx), settled, "idle ticks copied every surface");
        root.read_with(cx, |root, _| {
            assert!(
                root.persistence.timer.is_none(),
                "an idle window armed a tick"
            );
        });

        // a wheel notifies neither the root nor the session view.
        let before = store.load().unwrap().unwrap().state.surfaces[0].1.clone();
        let center = ev_gui::point(ev_gui::px(600.), ev_gui::px(130.));
        cx.simulate_event(ev_gui::ScrollWheelEvent {
            position: center,
            delta: ev_gui::ScrollDelta::Pixels(ev_gui::point(ev_gui::px(0.), ev_gui::px(-120.))),
            modifiers: ev_gui::Modifiers::default(),
            touch_phase: ev_gui::TouchPhase::Moved,
        });
        cx.executor().advance_clock(Duration::from_millis(749));
        cx.run_until_parked();
        assert_eq!(captures(cx), settled, "the tick came before its bound");
        cx.executor().advance_clock(Duration::from_millis(1));
        cx.run_until_parked();
        assert_eq!(captures(cx), settled + 1, "a scroll waited past the bound");
        store.flush().unwrap();
        let after = store.load().unwrap().unwrap().state.surfaces[0].1.clone();
        assert_ne!(before, after, "the scroll was not saved");

        // a draft saves through the tick a change arms, and a quit needs no tick.
        let view = root.read_with(cx, |root, _| root.retained[&key].clone());
        let saved_draft = || {
            let mut drafts = store.load().unwrap().unwrap().drafts;
            drafts.remove(&serde_json::to_string(&key).unwrap())
        };
        view.update(cx, |view, cx| view.recover_text("unsent", cx));
        tick(cx);
        store.flush().unwrap();
        assert_eq!(saved_draft(), Some(Draft::Inline("unsent".into())));
        view.update(cx, |view, cx| view.recover_text("at quit", cx));
        root.update(cx, |root, cx| assert!(root.workbench_keep_open(false, cx)));
        store.flush().unwrap();
        let quit = Draft::Inline("unsent\nat quit".into());
        assert_eq!(saved_draft(), Some(quit));
        cx.run_until_parked();
        root.read_with(cx, |root, _| {
            assert!(matches!(root.persistence.quit, QuitState::Ready));
        });
    }

    #[ev_gui::test]
    fn a_failed_write_is_reported_with_no_update_after_it(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        let (root, store, _, cx) = settled_window(directory.path(), cx);
        // a result still unpolled would wake the ticks below on its own.
        root.update(cx, |_, _| ());
        tick(cx);
        tick(cx);
        let record = directory.path().join("workbench.json");
        std::fs::remove_file(&record).unwrap();
        std::fs::create_dir(&record).unwrap();
        // no view changes, so that nothing but the write can wake the next tick.
        root.update(cx, |root, _| {
            let offline = ("gone".into(), format!("{:032x}", 6));
            let surface = (LocalState::default(), "offline".into());
            root.persistence.pending.insert(offline, surface);
        });
        tick(cx);
        let _ = store.flush();
        cx.run_until_parked();
        tick(cx);
        root.read_with(cx, |root, _| {
            assert!(matches!(root.persistence.status, Status::Unavailable));
        });
    }

    /// The store's worker serializes each record, so a surface on this
    /// machine holds it as a hung disk would.
    const STALLED: &str = "stalled";

    pub(super) fn stalling<S: serde::Serializer>(
        surfaces: &[(Key, LocalState)],
        to: S,
    ) -> Result<S::Ok, S::Error> {
        if surfaces.iter().any(|(key, _)| key.0 == STALLED) {
            std::thread::sleep(Duration::from_millis(200));
        }
        surfaces.serialize(to)
    }

    /// Saves a change no view holds, so nothing but the write can wake a tick.
    fn save_offline(root: &mut Root, machine: &str, n: u32, cx: &mut Context<Root>) {
        let offline = (machine.into(), format!("{n:032x}"));
        let surface = (LocalState::default(), "offline".into());
        root.persistence.pending.insert(offline, surface);
        root.save_workbench(cx);
    }

    #[ev_gui::test]
    fn saves_during_a_flush_wait_on_one_thread(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        let (root, _store, _, cx) = settled_window(directory.path(), cx);
        let settled = root.read_with(cx, |root, _| root.persistence.waiters);
        root.update(cx, |root, cx| {
            for n in 0..5 {
                save_offline(root, "gone", n, cx);
            }
            assert_eq!(root.persistence.waiters, settled + 1);
        });
        // the first can't answer for the saves after it, so one more follows.
        cx.run_until_parked();
        root.read_with(cx, |root, _| {
            assert_eq!(root.persistence.waiters, settled + 2);
            assert!(!root.persistence.flushing);
        });
    }

    #[ev_gui::test]
    fn a_write_the_waiters_barrier_missed_is_still_reported(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        let (root, store, _, cx) = settled_window(directory.path(), cx);
        // past every unpolled result, with one tick armed and nothing runnable.
        root.update(cx, |_, _| ());
        tick(cx);
        tick(cx);
        root.update(cx, |_, _| ());
        cx.run_until_parked();
        root.update(cx, |root, cx| save_offline(root, "gone", 0, cx));
        // the waiter polls, then its flush returns; it hasn't woken yet.
        assert!(cx.executor().tick());
        assert!(cx.executor().tick());
        let record = directory.path().join("workbench.json");
        std::fs::remove_file(&record).unwrap();
        std::fs::create_dir(&record).unwrap();
        // this write fails, behind a stall that outlasts the ticks below.
        root.update(cx, |root, cx| save_offline(root, STALLED, 1, cx));
        cx.run_until_parked();
        tick(cx);
        tick(cx);
        // the last tick saw nothing new, and no later update comes.
        let _ = store.flush();
        cx.run_until_parked();
        tick(cx);
        root.read_with(cx, |root, _| {
            assert!(matches!(root.persistence.status, Status::Unavailable));
        });
    }

    /// The prompt came first here, as the executor runs a queued flush before
    /// an answer can arrive.
    #[ev_gui::test]
    fn cancel_retracts_a_quit_whose_flush_a_tick_outran(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        let (root, _store, _, cx) = settled_window(directory.path(), cx);
        cx.update(|window, cx| root.update(cx, |root, cx| root.watch_window(window, cx)));
        let window = cx.update(|window, _| window.window_handle());
        root.update(cx, |root, cx| {
            let review =
                cx.new(|cx| crate::archive_review::Review::new("Chat", "Suggested", None, 1, cx));
            review.update(cx, crate::archive_review::Review::submit);
            root.archive_review = Some(review);
            assert!(root.keep_window_open(true, cx));
        });
        cx.run_until_parked();
        assert!(cx.has_pending_prompt());
        // a flush is out, stalled, and a tick saves past it. nothing runs yet.
        root.update(cx, |root, cx| {
            root.archive_review = None;
            assert!(root.keep_window_open(true, cx));
            assert!(matches!(root.persistence.quit, QuitState::Pending));
            let offline = ("gone".into(), format!("{:032x}", 6));
            let surface = (LocalState::default(), "typed".into());
            root.persistence.pending.insert(offline, surface);
            root.save_workbench(cx);
            assert!(matches!(root.persistence.quit, QuitState::Idle));
        });
        cx.simulate_prompt_answer("Cancel");
        cx.run_until_parked();
        assert!(
            window.update(cx, |_, _, _| ()).is_ok(),
            "the reader answered Cancel, and the window closed"
        );
    }

    #[ev_gui::test]
    fn refused_quits_leave_the_flush_budget_alone(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        let (root, _store, _, cx) = settled_window(directory.path(), cx);
        cx.update(|window, cx| root.update(cx, |root, cx| root.watch_window(window, cx)));
        let change = |root: &mut Root, n: u32| {
            let offline = ("gone".into(), format!("{:032x}", 6));
            let surface = (LocalState::default(), format!("{n}"));
            root.persistence.pending.insert(offline, surface);
        };
        for n in 0..8 {
            root.update(cx, |root, cx| {
                change(root, n);
                assert!(root.keep_window_open(true, cx));
                let review = cx
                    .new(|cx| crate::archive_review::Review::new("Chat", "Suggested", None, 1, cx));
                review.update(cx, crate::archive_review::Review::submit);
                // something that blocks arrives while the flush runs.
                root.archive_review = Some(review);
            });
            cx.run_until_parked();
            assert!(cx.has_pending_prompt(), "round {n}: the blocker asks");
            cx.simulate_prompt_answer("Cancel");
            cx.run_until_parked();
            root.update(cx, |root, _| root.archive_review = None);
        }
        // the workbench is quiet from here on, and nothing blocks.
        root.update(cx, |root, cx| {
            change(root, 100);
            root.keep_window_open(true, cx);
        });
        cx.run_until_parked();
        assert_eq!(cx.pending_prompt(), None, "a healthy quit should not ask");
    }

    #[ev_gui::test]
    fn a_tick_during_a_quit_flush_does_not_drop_the_quit(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        let (root, _store, key, cx) = settled_window(directory.path(), cx);
        cx.update(|window, cx| root.update(cx, |root, cx| root.watch_window(window, cx)));
        let view = root.read_with(cx, |root, _| root.retained[&key].clone());
        // the tick is armed and due, and nothing has run.
        root.update(cx, |_, _| ());
        cx.run_until_parked();
        cx.dispatcher.advance_clock_to_next_delayed();
        root.update(cx, |root, cx| assert!(root.keep_window_open(false, cx)));
        view.update(cx, |view, cx| view.recover_text("typed after", cx));
        // the timer goes first, so the tick queues ahead of the flush's answer.
        assert!(cx.dispatcher.tick(true));
        cx.run_until_parked();
        root.read_with(cx, |root, _| {
            assert!(matches!(root.persistence.quit, QuitState::Ready));
            assert!(root.exit_prompt.is_none());
        });
    }

    #[ev_gui::test]
    fn a_stream_that_outruns_every_quit_flush_ends_at_the_prompt(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        let (root, _store, _, cx) = settled_window(directory.path(), cx);
        cx.update(|window, cx| root.update(cx, |root, cx| root.watch_window(window, cx)));
        let window = cx.update(|window, _| window.window_handle());
        root.update(cx, |root, cx| assert!(root.keep_window_open(true, cx)));
        // a change on every foreground turn, so before every flush's answer.
        let stream = root.clone();
        cx.update(|_, cx| {
            cx.spawn(async move |cx| {
                for n in 0..200 {
                    let asked = stream.update(cx, |root, _| {
                        let offline = ("gone".into(), format!("{:032x}", 6));
                        let surface = (LocalState::default(), format!("{n}"));
                        root.persistence.pending.insert(offline, surface);
                        root.exit_prompt.is_some()
                    });
                    if asked.unwrap() {
                        break;
                    }
                    let mut yielded = false;
                    std::future::poll_fn(|cx| {
                        if std::mem::replace(&mut yielded, true) {
                            return std::task::Poll::Ready(());
                        }
                        cx.waker().wake_by_ref();
                        std::task::Poll::Pending
                    })
                    .await;
                }
            })
            .detach();
        });
        cx.run_until_parked();
        assert!(cx.has_pending_prompt(), "the quit outlived the stream");
        cx.simulate_prompt_answer("Cancel");
        cx.run_until_parked();
        assert!(window.update(cx, |_, _, _| ()).is_ok());
    }

    #[test]
    fn delayed_quit_acknowledgement_cannot_approve_a_new_generation() {
        let mut persistence = Persistence {
            generation: 1,
            quit: QuitState::Pending,
            ..Persistence::default()
        };
        let barrier_generation = persistence.generation;
        persistence.generation = 2;
        persistence.quit = QuitState::Pending;
        assert!(!persistence.acknowledge_quit(barrier_generation, QuitState::Ready));
        assert!(!matches!(persistence.quit, QuitState::Ready));
        assert!(persistence.acknowledge_quit(2, QuitState::Ready));
    }

    #[test]
    fn late_restore_never_overwrites_a_new_draft_and_explicit_recovery_merges_it() {
        let mut cx = TestAppContext::single();
        let root = cx.new(|cx| {
            let mut root = fixture::root(Seen::new(fixture::at(150)), cx);
            root.machines = Ok(fixture::listing(std::iter::once(fixture::session(5))));
            root
        });
        let key = ("mac".into(), format!("{:032x}", 5));
        root.update(&mut cx, |root, cx| {
            root.select_tab(&key, cx);
            root.session
                .as_ref()
                .unwrap()
                .update(cx, |view, cx| view.prefill("new edits", cx));
            root.restore_saved_surface(
                key.clone(),
                LocalState::default(),
                Some(Draft::Inline("saved text".into())),
                cx,
            );
            assert!(matches!(root.persistence.status, Status::Unavailable));
            assert_eq!(
                root.session.as_ref().unwrap().read(cx).box_text(cx),
                "new edits"
            );
            assert_eq!(root.persistence.conflicts[&key].1, "saved text");
            root.recover_saved_draft(&key, cx);
            assert_eq!(
                root.session.as_ref().unwrap().read(cx).box_text(cx),
                "new edits\nsaved text"
            );
            assert!(matches!(root.persistence.status, Status::Ready));
            assert_eq!(root.persistence.conflicts.len(), 0);
        });
    }

    #[test]
    fn conflicting_uncertain_forks_are_both_retained_and_can_be_resumed() {
        let mut cx = TestAppContext::single();
        let root = cx.new(|cx| {
            let mut root = fixture::root(Seen::new(fixture::at(150)), cx);
            root.machines = Ok(fixture::listing(std::iter::once(fixture::session(5))));
            root
        });
        let local = |prompt, identity| {
            let mut value = serde_json::to_value(LocalState::default()).unwrap();
            value["fork_composer"] =
                serde_json::json!({"seq":3,"prompt":prompt,"identity":identity});
            serde_json::from_value::<LocalState>(value).unwrap()
        };
        let current = local(
            "current uncertain prompt",
            serde_json::json!(["current-target", "current-input"]),
        );
        let recovered = local(
            "original saved prompt",
            serde_json::json!(["target", "input"]),
        );
        let key = ("mac".into(), format!("{:032x}", 5));
        root.update(&mut cx, |root, cx| {
            root.select_tab(&key, cx);
            let view = root.session.clone().unwrap();
            view.update(cx, |view, cx| {
                view.restore_local(current.clone(), "new edits", cx);
            });
            root.persistence
                .conflicts
                .insert(key.clone(), (recovered.clone(), "old draft".into()));
            root.persistence.status = Status::Unavailable;
            root.recover_saved_draft(&key, cx);
            assert!(root.persistence.conflicts.is_empty());
            assert!(matches!(root.persistence.status, Status::Ready));
            assert_eq!(
                view.read(cx).capture_local(cx).0.fork_recoveries,
                vec![recovered.fork_composer.clone().unwrap()]
            );
            let active = view.read(cx).capture_local(cx).0.fork_composer.unwrap();
            assert_eq!(
                active.identity,
                current.fork_composer.as_ref().unwrap().identity
            );
            assert_eq!(view.read(cx).box_text(cx), "new edits\nold draft");
            view.update(cx, |view, cx| view.resume_fork_composer(0, cx));
            assert_eq!(
                view.read(cx)
                    .capture_local(cx)
                    .0
                    .fork_composer
                    .unwrap()
                    .identity,
                recovered.fork_composer.as_ref().unwrap().identity
            );
            assert_eq!(
                view.read(cx).capture_local(cx).0.fork_recoveries,
                vec![active]
            );
        });
    }

    #[ev_gui::test]
    fn file_only_owner_persists_composer_without_restoring_transient_file(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        let store = Arc::new(Store::<Snapshot>::open(directory.path().to_path_buf()).unwrap());
        let key = ("mac".into(), format!("{:032x}", 5));
        let root = cx.new(|cx| {
            let mut root = fixture::root(Seen::new(fixture::at(150)), cx);
            root.machines = Ok(fixture::listing(std::iter::once(fixture::session(5))));
            root.persistence.store = Some(store.clone());
            root.select_tab(&key, cx);
            root.session.as_ref().unwrap().update(cx, |view, cx| {
                view.recover_text("unsent composer", cx);
                view.show_file("a.rs", "transient file draft".into(), cx);
            });
            root
        });
        cx.run_until_parked();
        root.update(cx, |root, cx| {
            root.close_tab_by_reader(&key, cx);
            assert_eq!(root.workbench.references(), std::slice::from_ref(&key));
            assert!(!root.tabs.contains(&key));
            root.save_workbench(cx);
            assert_eq!(
                root.workbench.columns.len(),
                1,
                "saving must not mutate live placement"
            );
        });
        store.flush().unwrap();
        let restored = store.load().unwrap().unwrap();
        assert_eq!(
            restored.state.workbench.columns,
            [] as [super::super::workbench::Column; 0]
        );
        assert_eq!(restored.state.surfaces.len(), 1);
        assert_eq!(restored.state.surfaces[0].0, key);
        assert!(
            matches!(restored.drafts.get(&serde_json::to_string(&key).unwrap()), Some(Draft::Inline(text)) if text == "unsent composer")
        );
        let restarted = cx.new(|cx| {
            let mut root = fixture::root(Seen::new(fixture::at(150)), cx);
            root.machines = Ok(fixture::listing(std::iter::once(fixture::session(5))));
            root.restore_record(restored, cx);
            assert_eq!(
                root.workbench.columns,
                [] as [super::super::workbench::Column; 0]
            );
            assert!(root.file_tabs.is_empty());
            assert_eq!(root.persistence.pending[&key].1, "unsent composer");
            root.select_tab(&key, cx);
            root
        });
        restarted.read_with(cx, |root, cx| {
            let view = root.session.as_ref().unwrap().read(cx);
            assert_eq!(view.box_text(cx), "unsent composer");
            assert!(view.file_editor().is_none());
            assert!(view.file_tab(cx).is_none());
        });
    }

    #[test]
    fn unavailable_restored_slots_keep_identity_and_bind_when_the_machine_returns() {
        let mut cx = TestAppContext::single();
        let root = cx.new(|cx| fixture::root(Seen::new(fixture::at(150)), cx));
        let key = ("mac".into(), format!("{:032x}", 5));
        let mut workbench = Workbench::default();
        workbench.focus(&key);
        let mut drafts = BTreeMap::new();
        drafts.insert(
            serde_json::to_string(&key).unwrap(),
            Draft::Inline("offline draft".into()),
        );
        root.update(&mut cx, |root, cx| {
            root.restore_record(
                Restored {
                    state: Snapshot {
                        workbench,
                        surfaces: vec![(key.clone(), LocalState::default())],
                    },
                    drafts,
                },
                cx,
            );
            assert_eq!(root.tabs, vec![key.clone()]);
            assert!(root.session.is_none());
            assert_eq!(root.persistence.pending[&key].1, "offline draft");
            root.take_listing(
                Ok(fixture::listing(std::iter::once(fixture::session(5)))),
                cx,
            );
            assert_eq!(root.selected.as_ref(), Some(&key));
            assert_eq!(
                root.session.as_ref().unwrap().read(cx).box_text(cx),
                "offline draft"
            );
            assert!(
                root.composer_focus.is_none(),
                "restore must not take native focus"
            );
        });
    }
    #[ev_gui::test]
    fn restored_terminal_activates_focus_and_owns_new_terminal(cx: &mut TestAppContext) {
        use super::super::workbench::Surface;
        let key = ("mac".into(), format!("{:032x}", 5));
        let id = "d".repeat(32);
        let root = cx.new(|cx| {
            let mut root = fixture::root(Seen::new(fixture::at(150)), cx);
            root.machines = Ok(fixture::listing(std::iter::once(fixture::session(5))));
            let mut workbench = Workbench::default();
            workbench.open_terminal(&key, id.clone());
            root.restore_record(
                Restored {
                    state: Snapshot {
                        workbench,
                        surfaces: Vec::new(),
                    },
                    drafts: BTreeMap::new(),
                },
                cx,
            );
            root
        });
        root.update(cx, |root,cx| {
            assert_eq!(root.selected.as_ref(),Some(&key));
            assert!(root.terminals[&id].update(cx,|terminal,_|terminal.take_focus_request()));
            // ownership comes from the focused surface, not stale selection.
            root.selected = None;
            root.new_terminal(cx);
            assert!(matches!(root.workbench.focused.as_ref(),Some(Surface::Terminal { owner, id:new }) if owner==&key && new!=&id));
            assert_eq!(root.terminals.len(),2);
        });
    }
    #[ev_gui::test]
    fn restored_terminal_late_client_does_not_steal_page(cx: &mut TestAppContext) {
        let key = ("mac".into(), format!("{:032x}", 5));
        let id = "e".repeat(32);
        let root = cx.new(|cx| {
            let mut root = fixture::root(Seen::new(fixture::at(150)), cx);
            let mut workbench = Workbench::default();
            workbench.open_terminal(&key, id.clone());
            root.restore_record(
                Restored {
                    state: Snapshot {
                        workbench,
                        surfaces: Vec::new(),
                    },
                    drafts: BTreeMap::new(),
                },
                cx,
            );
            assert!(root.selected.is_none());
            assert!(!root.terminals.contains_key(&id));
            root
        });
        root.update(cx, |root, cx| {
            root.take_listing(
                Ok(fixture::listing(std::iter::once(fixture::session(5)))),
                cx,
            );
            assert_eq!(root.selected.as_ref(), Some(&key));
            assert!(root.terminals[&id].update(cx, |terminal, _| terminal.take_focus_request()));
            root.show_machine("mac", cx);
            root.selected = None;
            root.rebind_workbench(cx);
            assert!(root.page.is_some());
            assert!(root.selected.is_none());
            assert!(!root.terminals[&id].update(cx, |terminal, _| terminal.take_focus_request()));
        });
    }
    #[ev_gui::test]
    fn restored_terminal_takes_window_focus_without_click(cx: &mut TestAppContext) {
        let owner = ("mac".into(), format!("{:032x}", 5));
        let id = "c".repeat(32);
        let (root, cx) = cx.add_window_view(|_, cx| {
            let mut root = fixture::root(Seen::new(fixture::at(150)), cx);
            root.machines = Ok(fixture::listing(std::iter::once(fixture::session(5))));
            let mut workbench = Workbench::default();
            workbench.open_terminal(&owner, id.clone());
            root.restore_record(
                Restored {
                    state: Snapshot {
                        workbench,
                        surfaces: Vec::new(),
                    },
                    drafts: BTreeMap::new(),
                },
                cx,
            );
            root
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            root.read_with(cx, |root, cx| {
                assert_eq!(root.selected.as_ref(), Some(&owner));
                assert!(root.terminals[&id].read(cx).focus().is_focused(window));
                assert_eq!(
                    root.terminals.len(),
                    1,
                    "restore may not create a substitute tab"
                );
            });
        });
    }
}
