//! Pending forks are discoverable even if window restoration cannot load.
use super::Root;
use crate::fork_intents::Intent;
use gpui::{Context, IntoElement, ParentElement, Styled, div, prelude::*};

#[derive(Default)]
pub(super) struct Recovery {
    pub(super) directory: Option<std::path::PathBuf>,
    generation: u64,
    records: Vec<Intent>,
    focus: std::collections::HashMap<String, gpui::FocusHandle>,
    armed: Option<String>,
}

impl Root {
    pub(super) fn prepare_fork_recovery(&mut self, cx: &mut Context<Self>) {
        self.fork_recovery.focus.retain(|key, _| {
            key == "close"
                || self
                    .fork_recovery
                    .records
                    .iter()
                    .any(|intent| &intent.target == key)
        });
        for key in self
            .fork_recovery
            .records
            .iter()
            .map(|intent| intent.target.clone())
            .chain(std::iter::once("close".into()))
        {
            self.fork_recovery
                .focus
                .entry(key)
                .or_insert_with(|| cx.focus_handle());
        }
    }

    pub(super) fn recovery_action_focus(&self, key: &str) -> gpui::FocusHandle {
        self.fork_recovery.focus[key].clone()
    }

    pub(super) fn tab_recovery_action(
        &mut self,
        reverse: bool,
        window: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) {
        self.prepare_fork_recovery(cx);
        self.fork_recovery.armed = None;
        let keys: Vec<_> = self
            .fork_recovery
            .records
            .iter()
            .map(|intent| intent.target.as_str())
            .chain(std::iter::once("close"))
            .collect();
        let focused = keys
            .iter()
            .position(|key| self.fork_recovery.focus[*key].is_focused(window));
        let next = match (focused, reverse) {
            (Some(index), true) => (index + keys.len() - 1) % keys.len(),
            (Some(index), false) => (index + 1) % keys.len(),
            (None, true) => keys.len() - 1,
            (None, false) => 0,
        };
        self.fork_recovery.focus[keys[next]].focus(window);
    }

    pub(super) fn recovery_action_is_focused(&self, window: &gpui::Window) -> bool {
        self.fork_recovery
            .focus
            .values()
            .any(|focus| focus.is_focused(window))
    }

    pub(super) fn arm_recovery_action(
        &mut self,
        key: &str,
        event: &gpui::KeyDownEvent,
        window: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) {
        if matches!(event.keystroke.key.as_str(), "enter" | "space")
            && !event.keystroke.modifiers.modified()
        {
            if self
                .fork_recovery
                .focus
                .get(key)
                .is_some_and(|focus| focus.is_focused(window))
            {
                self.fork_recovery.armed = Some(key.into());
            }
            window.prevent_default();
            cx.stop_propagation();
        }
    }

    pub(super) fn activate_recovery_action(
        &mut self,
        key: &str,
        event: &gpui::KeyUpEvent,
        window: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) {
        if matches!(event.keystroke.key.as_str(), "enter" | "space")
            && !event.keystroke.modifiers.modified()
        {
            let armed = self.fork_recovery.armed.take();
            if armed.as_deref() == Some(key)
                && self
                    .fork_recovery
                    .focus
                    .get(key)
                    .is_some_and(|focus| focus.is_focused(window))
            {
                if key == "close" {
                    self.show_recovery_drafts(cx);
                } else if let Some(intent) = self
                    .fork_recovery
                    .records
                    .iter()
                    .find(|intent| intent.target == key)
                    .cloned()
                {
                    self.resume_fork_intent(&intent, cx);
                }
            }
            window.prevent_default();
            cx.stop_propagation();
        }
    }

    pub(super) fn refresh_fork_intents(&mut self, cx: &mut Context<Self>) {
        let Some(directory) = self.fork_recovery.directory.clone() else {
            return;
        };
        self.fork_recovery.generation += 1;
        let generation = self.fork_recovery.generation;
        cx.spawn(async move |this, cx| {
            let result = cx.background_executor().spawn(async move { crate::fork_intents::discover(&directory) }).await;
            let _ = this.update(cx, |root, cx| {
                if generation != root.fork_recovery.generation { return; }
                match result {
                    Ok((records, errors)) => {
                        let newly_found = records.iter().any(|record| !root.fork_recovery.records.iter().any(|old| old.target == record.target));
                        root.fork_recovery.records = records;
                        if newly_found { root.report("info", "Pending forks available", "Open File > Recovery Drafts to resume a pending fork. No prompt is sent automatically.", cx); }
                        for error in errors { root.report("failed", "Pending fork could not be read", error, cx); }
                    }
                    Err(error) => root.report("failed", "Pending forks unavailable", format!("{error}. Preserve the fork recovery directory and retry."), cx),
                }
                cx.notify();
            });
        }).detach();
    }

    pub(super) fn fork_recovery_rows(&self, cx: &mut Context<Self>) -> Vec<gpui::AnyElement> {
        self.fork_recovery
            .records
            .iter()
            .map(|intent| {
                let target = intent.target.clone();
                let down = intent.target.clone();
                let up = intent.target.clone();
                let selector = format!("recover-fork-{}", intent.target);
                let label = if intent.input.is_some() {
                    "Recover fork prompt"
                } else {
                    "Retry opening fork"
                };
                div()
                    .id(crate::cards::hashed("recover-fork", &intent.target))
                    .debug_selector(move || selector.clone())
                    .flex_none()
                    .w_full()
                    .min_w_0()
                    .py_2()
                    .child(div().child(format!(
                        "Fork of {} on {} through message {}",
                        intent.source, intent.machine, intent.seq
                    )))
                    .when(!intent.prompt.is_empty(), |row| {
                        row.child(
                            div()
                                .text_sm()
                                .child(intent.prompt.chars().take(160).collect::<String>()),
                        )
                    })
                    .child(
                        div()
                            .id(crate::cards::hashed("resume-fork", &intent.target))
                            .track_focus(&self.recovery_action_focus(&intent.target))
                            .tab_index(0)
                            .focus(|button| button.bg(crate::theme::hover()))
                            .cursor_pointer()
                            .child(label)
                            .on_key_down(cx.listener(move |root, event, window, cx| {
                                root.arm_recovery_action(&down, event, window, cx);
                            }))
                            .on_key_up(cx.listener(move |root, event, window, cx| {
                                root.activate_recovery_action(&up, event, window, cx);
                            }))
                            .on_click(cx.listener(move |root, _, _, cx| {
                                if let Some(saved) = root
                                    .fork_recovery
                                    .records
                                    .iter()
                                    .find(|intent| intent.target == target)
                                    .cloned()
                                {
                                    root.resume_fork_intent(&saved, cx);
                                }
                            })),
                    )
                    .into_any_element()
            })
            .collect()
    }

    fn resume_fork_intent(&mut self, intent: &Intent, cx: &mut Context<Self>) {
        let Some(client) = self.client_for(&intent.machine) else {
            self.report("failed", "Fork machine unavailable", "Reconnect this machine before resuming the fork. Its saved prompt and retry identity remain available.", cx);
            return;
        };
        self.select(intent.machine.clone(), intent.source.clone(), &client, cx);
        if self.selected.as_ref() != Some(&(intent.machine.clone(), intent.source.clone())) {
            self.report("failed", "Could not select fork source", "Finish the current archive review before resuming this fork. Its saved request is unchanged.", cx);
            return;
        }
        let Some(view) = self.session.clone() else {
            return;
        };
        view.update(cx, |view, cx| view.recover_fork_intent(intent, cx));
        self.show_recovery_drafts(cx);
        self.focus_composer(cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::TestAppContext;

    #[cfg(feature = "perf")]
    #[gpui::test]
    fn recovery_rows_do_not_copy_hidden_prompt_bytes(cx: &mut TestAppContext) {
        let (root, cx) = crate::root::recovery_tests::setup(cx);
        root.update(cx, |root, cx| {
            root.fork_recovery.records.push(Intent::new(
                "mac".into(),
                format!("{:032x}", 5),
                7,
                ev_client::new_input_id(),
                Some(ev_client::new_input_id()),
                "x".repeat(160),
            ));
            root.prepare_fork_recovery(cx);
            let measure = |root: &Root, cx: &mut Context<Root>| {
                let before = ev_view_ui::bench::alloc::counted();
                let rows = root.fork_recovery_rows(cx);
                std::hint::black_box(&rows);
                (ev_view_ui::bench::alloc::counted() - before).bytes
            };
            let _ = measure(root, cx);
            let short = measure(root, cx);
            root.fork_recovery.records[0].prompt = "x".repeat(1 << 20);
            let _ = measure(root, cx);
            let long = measure(root, cx);
            eprintln!("recovery row allocations: short={short}, long={long} bytes");
            assert!(
                long <= short + 4096,
                "hidden prompt bytes must not scale UI frame allocations: {short} -> {long}"
            );
        });
    }

    #[gpui::test]
    fn pending_fork_recovery_is_keyboard_reachable_without_touching_the_composer(
        cx: &mut TestAppContext,
    ) {
        let (root, cx) = crate::root::recovery_tests::setup(cx);
        root.update(cx, |root, _| {
            root.fork_recovery.records.push(Intent::new(
                "mac".into(),
                format!("{:032x}", 5),
                7,
                ev_client::new_input_id(),
                Some(ev_client::new_input_id()),
                "saved fork prompt".into(),
            ));
        });
        cx.simulate_keystrokes("cmd-alt-shift-r");
        cx.run_until_parked();
        cx.simulate_keystrokes("tab shift-tab tab");
        root.read_with(cx, |root, cx| {
            assert_eq!(root.selected.as_ref().unwrap().1, format!("{:032x}", 7));
            assert_eq!(
                root.session.as_ref().unwrap().read(cx).box_text(cx),
                "draft 7"
            );
        });
        cx.simulate_event(gpui::KeyDownEvent {
            keystroke: gpui::Keystroke::parse("enter").unwrap(),
            is_held: false,
        });
        root.read_with(cx, |root, _| {
            assert!(root.recovery_open(), "activation waits for key release");
        });
        cx.simulate_event(gpui::KeyUpEvent {
            keystroke: gpui::Keystroke::parse("enter").unwrap(),
        });
        cx.run_until_parked();
        root.read_with(cx, |root, cx| {
            assert_eq!(root.selected.as_ref().unwrap().1, format!("{:032x}", 5));
            assert_eq!(
                root.retained[&("mac".into(), format!("{:032x}", 7))]
                    .read(cx)
                    .box_text(cx),
                "draft 7"
            );
            assert_eq!(
                root.session.as_ref().unwrap().read(cx).box_text(cx),
                "draft 5"
            );
        });
    }
}
