//! process presentation stays subordinate to the transcript's shell index.
use std::{cell::RefCell, collections::HashMap, rc::Rc};

use ev_gui::{
    AnyElement, App, AppContext as _, ClipboardItem, Context, Entity, IntoElement, div, prelude::*,
};
use ev_protocol::{Entry, Item, ShellProcess, Transcript};

use super::{
    Key, SessionView,
    rows::{Folds, Row, Step},
};

#[derive(Default)]
pub(super) struct Surfaces {
    views: RefCell<HashMap<Key, Entity<crate::terminal::Terminal>>>,
    sizes: RefCell<HashMap<Key, u64>>,
    shapes: RefCell<HashMap<Key, u64>>,
}

impl Surfaces {
    pub(super) fn retain(&self, keep: impl Fn(&Key) -> bool) {
        self.views.borrow_mut().retain(|key, _| keep(key));
        self.sizes.borrow_mut().retain(|key, _| keep(key));
        self.shapes.borrow_mut().retain(|key, _| keep(key));
    }

    pub(super) fn showcase_expand(&self, expanded: bool, cx: &mut Context<SessionView>) {
        for terminal in self.views.borrow().values() {
            terminal.update(cx, |terminal, cx| {
                terminal.show_output(expanded);
                cx.notify();
            });
        }
    }

    pub(super) fn clear(&self) {
        self.views.borrow_mut().clear();
        self.sizes.borrow_mut().clear();
        self.shapes.borrow_mut().clear();
    }
}

pub(super) fn consumed(t: &Transcript, folds: &Folds, key: Key, originals: bool) -> bool {
    let Some(process) = t.shells.process((key.entry, key.item)) else {
        return false;
    };
    if originals
        || process.origin == (key.entry, key.item)
        || folds.shells.contains(&Key {
            entry: process.origin.0,
            item: process.origin.1,
            ..key
        })
    {
        return false;
    }
    // errors, structured tests, and attachments still get their ordinary rows.
    let Some(Entry::Turn(turn)) = t.entries.get(key.entry) else {
        return false;
    };
    !matches!(turn.items.get(key.item), Some(Item::Tool(tool)) if tool.result.as_ref().is_some_and(|r|
        r.failed || r.interrupted || r.skipped || r.attachments.as_ref().is_some_and(|a| !a.is_empty()) || r.facts.as_ref().is_some_and(|f| f.tests.is_some())))
}

impl SessionView {
    pub(super) fn terminal_shape(&self, row: Row) -> u64 {
        let key = match row {
            Row::Item(e, i) | Row::Nested(e, i) => Key::top(e, i),
            Row::Child(call, Step::Item(e, i) | Step::Nested(e, i)) => Key::child(call, e, i),
            _ => return 0,
        };
        let process = self
            .transcript_of(key)
            .and_then(|t| t.shells.process((key.entry, key.item)));
        let revision = process.map_or(0, |p| p.revision);
        let shape = revision.rotate_left(11)
            ^ self
                .terminal_surfaces
                .sizes
                .borrow()
                .get(&key)
                .copied()
                .unwrap_or(0)
                .rotate_left(29)
            ^ u64::from(self.folds.shells.contains(&key)) << 9
            ^ u64::from(self.feed_search.is_some()) << 10;
        if process.is_some_and(|p| p.origin == (key.entry, key.item)) {
            self.terminal_surfaces
                .shapes
                .borrow_mut()
                .insert(key, shape);
        }
        shape
    }

    /// refresh only retained process origins, without rebuilding their entry.
    pub(super) fn refresh_terminal_entry(&mut self, entry: usize) {
        self.refresh_activity_headers(entry);
        if self.feed_search.is_some() {
            return;
        }
        let start = self
            .rows
            .partition_point(|(row, _)| super::rows::row_entry(*row) < entry);
        let end = self
            .rows
            .partition_point(|(row, _)| super::rows::row_entry(*row) <= entry);
        for ix in start..end {
            let (row, shape) = self.rows[ix];
            let key = match row {
                Row::Item(e, i) | Row::Nested(e, i) => Key::top(e, i),
                _ => continue,
            };
            if self.folds.shells.contains(&key) {
                continue;
            }
            let old = self.terminal_surfaces.shapes.borrow().get(&key).copied();
            let Some(old) = old else { continue };
            let new = self.terminal_shape(row);
            if old != new {
                let updated = (row, shape ^ old ^ new);
                self.splice_after_events(ix..ix + 1, &[updated]);
                self.rows[ix] = updated;
            }
        }
    }

    pub(super) fn terminal_card(
        &self,
        key: Key,
        view: &Entity<Self>,
        cx: &mut App,
    ) -> Option<AnyElement> {
        if self.feed_search.is_some() || self.folds.shells.contains(&key) {
            return None;
        }
        let process = self
            .transcript_of(key)?
            .shells
            .process((key.entry, key.item))?;
        if process.origin != (key.entry, key.item) {
            return None;
        }
        let mut surfaces = self.terminal_surfaces.views.borrow_mut();
        let terminal = surfaces.entry(key).or_insert_with(|| {
            let copy = view.downgrade();
            let originals = view.downgrade();
            let resize = view.downgrade();
            cx.new(|_| {
                let mut terminal = crate::terminal::Terminal::new(
                    command(
                        self.transcript_of(key).expect("origin transcript"),
                        process.origin,
                    )
                    .to_owned(),
                    Rc::new(move |cx| {
                        let _ = copy.update(cx, |view, cx| view.copy_terminal(key, cx));
                    }),
                    Rc::new(move |cx| {
                        let _ =
                            originals.update(cx, |view, cx| view.show_shell_observations(key, cx));
                    }),
                );
                if let Some(Entry::Turn(turn)) = self
                    .transcript_of(key)
                    .and_then(|t| t.entries.get(key.entry))
                    && let Some(Item::Tool(tool)) = turn.items.get(key.item)
                {
                    if self.showcase.offline() {
                        let failed_tests = tool
                            .result
                            .as_ref()
                            .and_then(|result| result.facts.as_ref())
                            .and_then(|facts| facts.tests.as_ref())
                            .is_some_and(|tests| tests.totals.failed > 0);
                        terminal.show_output(self.folds.tests_open(key, failed_tests));
                    }
                    terminal.set_metadata(
                        crate::cards::experiment_metadata(&tool.call),
                        tool.call.name == "experiment",
                    );
                }
                terminal.on_resize(Rc::new(move |cx| {
                    let _ = resize.update(cx, |view, cx| {
                        *view
                            .terminal_surfaces
                            .sizes
                            .borrow_mut()
                            .entry(key)
                            .or_default() += 1;
                        view.relayout_from(false, key.row_entry());
                        cx.notify();
                    });
                }));
                terminal
            })
        });
        let timing = self
            .transcript_of(key)
            .and_then(|t| t.entries.get(key.entry))
            .and_then(|entry| match entry {
                Entry::Turn(turn) => turn.items.get(key.item),
                _ => None,
            })
            .and_then(|item| match item {
                Item::Tool(tool) => process_timing(process, tool.result.as_ref()),
                _ => None,
            });
        terminal.update(cx, |terminal, cx| {
            terminal.set_semantic_colors(self.showcase.semantic(), cx);
            terminal.sync(process, cx);
            terminal.set_timing(timing, cx);
        });
        Some(terminal.clone().into_any_element())
    }

    fn copy_terminal(&self, key: Key, cx: &mut App) {
        if let Some(transcript) = self.transcript_of(key)
            && let Some(process) = transcript.shells.process((key.entry, key.item))
        {
            cx.write_to_clipboard(ClipboardItem::new_string(copy_text(transcript, process)));
        }
    }

    pub(super) fn show_shell_observations(&mut self, key: Key, cx: &mut Context<Self>) {
        let locations = self
            .transcript_of(key)
            .and_then(|t| t.shells.process((key.entry, key.item)))
            .map(|p| {
                std::iter::once(p.origin)
                    .chain(p.observations.iter().map(|o| o.at))
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        self.folds.shells.insert(key);
        for (entry, item) in locations {
            self.folds.calls.insert(Key { entry, item, ..key });
            self.folds
                .open
                .insert(key.call.map_or(entry, |call| call.0));
        }
        self.relayout(false);
        cx.notify();
    }

    pub(super) fn original_shell_header(
        &self,
        key: Key,
        body: AnyElement,
        view: &Entity<Self>,
    ) -> AnyElement {
        let Some(process) = self
            .transcript_of(key)
            .and_then(|t| t.shells.process((key.entry, key.item)))
        else {
            return body;
        };
        let origin = Key {
            entry: process.origin.0,
            item: process.origin.1,
            ..key
        };
        if !self.folds.shells.contains(&origin) || self.feed_search.is_some() {
            return body;
        }
        let back = view.clone();
        let copy = view.clone();
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .flex()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .id("return-to-terminal")
                            .focusable()
                            .tab_index(0)
                            .cursor_pointer()
                            .text_color(crate::theme::link())
                            .text_size(ev_gui::px(12.))
                            .on_click(move |_, _, cx| {
                                back.update(cx, |view, cx| {
                                    view.folds.shells.remove(&origin);
                                    view.relayout(false);
                                    cx.notify();
                                });
                            })
                            .child("← Return to terminal"),
                    )
                    .child(
                        div()
                            .id("copy-shell-original")
                            .focusable()
                            .tab_index(0)
                            .cursor_pointer()
                            .text_color(crate::theme::muted())
                            .text_size(ev_gui::px(12.))
                            .on_click(move |_, _, cx| {
                                let session = copy.read(cx);
                                if let Some(Entry::Turn(turn)) = session
                                    .transcript_of(key)
                                    .and_then(|t| t.entries.get(key.entry))
                                    && let Some(Item::Tool(tool)) = turn.items.get(key.item)
                                    && let Some(result) = &tool.result
                                {
                                    let text = result.text.clone();
                                    cx.write_to_clipboard(ClipboardItem::new_string(text));
                                }
                            })
                            .child("Copy original result"),
                    ),
            )
            .child(body)
            .into_any_element()
    }
}

fn command(transcript: &Transcript, at: (usize, usize)) -> &str {
    let Some(Entry::Turn(turn)) = transcript.entries.get(at.0) else {
        return "";
    };
    let Some(Item::Tool(tool)) = turn.items.get(at.1) else {
        return "";
    };
    tool.call
        .arguments
        .get("command")
        .and_then(|value| value.as_str())
        .unwrap_or_default()
}

fn copy_text(transcript: &Transcript, process: &ShellProcess) -> String {
    let mut text = format!("$ {}\n", command(transcript, process.origin));
    for observation in &process.observations {
        if observation.truncated {
            text.push_str("\n[Output gap: this observation was truncated]\n");
        }
        if let Some(output) = &observation.output {
            text.push_str(output);
        } else {
            text.push_str("\n[Output unavailable; inspect the original observation]\n");
        }
    }
    text
}

fn process_timing(
    process: &ShellProcess,
    result: Option<&ev_protocol::ToolResult>,
) -> Option<String> {
    if process
        .observations
        .iter()
        .any(|observation| observation.running == Some(true))
    {
        return None;
    }
    crate::tools::timing::completed(result)
}

#[cfg(test)]
mod tests;
