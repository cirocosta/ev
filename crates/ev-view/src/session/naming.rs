//! Naming the session: its title in the bar or the inspector and its
//! description in the inspector, edited in place. An edit needs no
//! control, since it changes no turn; the server records a meta event
//! that the stream brings back.

use ev_gui::{
    AnyElement, AppContext as _, Context, ElementId, Entity, IntoElement, ParentElement, Styled,
    Subscription, Window, div, prelude::*, px,
};
use ev_protocol::command::Meta;

use super::{SessionView, short};
use crate::cards::clickable;
use crate::editor::{Editor, EditorEvent};
use crate::theme;

/// What a person may name: the title or the description.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Field {
    Title,
    Description,
}

impl Field {
    fn placeholder(self) -> &'static str {
        match self {
            Field::Title => "Name this session",
            Field::Description => "What is this session for?",
        }
    }

    pub(crate) fn noun(self) -> &'static str {
        match self {
            Field::Title => "title",
            Field::Description => "description",
        }
    }
}

/// Where an editor opened: only that place shows it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Surface {
    Bar,
    Inspector,
}

/// A title or description being edited.
pub struct Naming {
    pub field: Field,
    pub surface: Surface,
    pub editor: Entity<Editor>,
    /// The edit is on its way to the server.
    pub saving: bool,
    /// Why the last save failed.
    pub error: Option<String>,
    /// What the editor started from: saving it unchanged edits nothing.
    seed: String,
    take_focus: bool,
    _events: Subscription,
}

/// Where a title or description comes from: a person or the label routine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Described {
    pub text: String,
    pub edited: bool,
}

/// Where the keys go once an editor closes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Refocus {
    /// Wherever they are.
    Kept,
    /// Back to the message box.
    Box,
    /// Only if an asynchronous close still owns the keys.
    IfFocused(ev_gui::FocusHandle),
}

impl SessionView {
    /// The title a person set, else the label's, the first line of the
    /// first input, or the id.
    pub fn title(&self) -> String {
        let state = &self.transcript.state;
        let person = state.meta.title.as_ref().map(|e| e.text.as_str());
        let label = self.label.as_ref().map(|l| l.title.as_str());
        let first = state.title.lines().next().unwrap_or_default();
        [person, label, Some(first)]
            .into_iter()
            .flatten()
            .find(|t| !t.trim().is_empty())
            .unwrap_or_else(|| short(&self.id))
            .to_string()
    }

    /// The description a person set, else the label's.
    pub fn description(&self) -> Option<Described> {
        if let Some(e) = &self.transcript.state.meta.description {
            return Some(Described {
                text: e.text.clone(),
                edited: true,
            });
        }
        let label = self.label.as_ref().map(|l| l.description.trim());
        label.filter(|t| !t.is_empty()).map(|text| Described {
            text: text.to_string(),
            edited: false,
        })
    }

    /// Whether a person set `field`, so that it can be reset to auto.
    pub fn set_by_person(&self, field: Field) -> bool {
        let meta = &self.transcript.state.meta;
        match field {
            Field::Title => meta.title.is_some(),
            Field::Description => meta.description.is_some(),
        }
    }

    /// The text `field` shows now, which an edit starts from.
    fn current(&self, field: Field) -> String {
        match field {
            Field::Title => self.title(),
            Field::Description => self.description().map(|d| d.text).unwrap_or_default(),
        }
    }

    /// Opens `field` for editing on `surface`, holding what it shows now.
    pub fn start_naming(&mut self, field: Field, surface: Surface, cx: &mut Context<Self>) {
        if !self.replayed {
            self.pending_naming = Some((field, surface));
            return;
        }
        let text = self.current(field);
        let editor = cx.new(|cx| {
            let mut editor = Editor::new(field.placeholder(), cx);
            editor.set_text(&text, cx);
            editor.select_everything(cx);
            editor
        });
        let events = cx.subscribe(&editor, |view, _, e: &EditorEvent, cx| match e {
            EditorEvent::Send | EditorEvent::Queue => view.save_naming(cx),
            EditorEvent::Interrupt => view.cancel_naming(cx),
            EditorEvent::Complete
            | EditorEvent::Move(_)
            | EditorEvent::Pasted
            | EditorEvent::EditDraft => {}
        });
        self.naming = Some(Naming {
            field,
            surface,
            editor,
            saving: false,
            error: None,
            seed: text,
            take_focus: true,
            _events: events,
        });
        cx.notify();
    }

    /// Gives the editor the keys when it just opened.
    pub(super) fn focus_naming(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(naming) = self.naming.as_mut()
            && std::mem::take(&mut naming.take_focus)
        {
            ev_gui::Focusable::focus_handle(naming.editor.read(cx), cx).focus(window);
        } else if std::mem::take(&mut self.changing.focus_pending) {
            self.changing.focus.focus(window);
        } else if self.naming.is_none() {
            let focus = match std::mem::replace(&mut self.refocus, Refocus::Kept) {
                Refocus::Box => true,
                Refocus::IfFocused(owner) => owner.contains_focused(window, cx),
                Refocus::Kept => false,
            };
            if focus {
                self.focus_box(window, cx);
            }
        }
    }

    pub fn cancel_naming(&mut self, cx: &mut Context<Self>) {
        if self.naming.take().is_some() {
            self.refocus = Refocus::Box;
            cx.notify();
        }
    }

    /// Sends what the editor holds. Text that shows already closes the
    /// editor without an edit, and empty text resets to auto.
    fn save_naming(&mut self, cx: &mut Context<Self>) {
        let Some(naming) = self.naming.as_ref().filter(|n| !n.saving) else {
            return;
        };
        let field = naming.field;
        let raw = naming.editor.read(cx).text().to_string();
        let text = match field {
            Field::Title => raw.split_whitespace().collect::<Vec<_>>().join(" "),
            Field::Description => raw.trim().to_string(),
        };
        let unchanged = if text.is_empty() {
            !self.set_by_person(field)
        } else {
            text == naming.seed.trim()
        };
        if unchanged {
            self.cancel_naming(cx);
            return;
        }
        self.send_meta(field, text, cx);
    }

    /// Clears what a person set of `field`, so that the label's shows.
    pub fn reset_meta(&mut self, field: Field, cx: &mut Context<Self>) {
        if self.set_by_person(field) {
            self.send_meta(field, String::new(), cx);
        }
    }

    fn send_meta(&mut self, field: Field, text: String, cx: &mut Context<Self>) {
        let change = match field {
            Field::Title => Meta {
                title: Some(text),
                ..Meta::default()
            },
            Field::Description => Meta {
                description: Some(text),
                ..Meta::default()
            },
        };
        // the editor this save closes, if it is still the open one.
        let editor = self
            .naming
            .as_mut()
            .filter(|n| n.field == field)
            .map(|naming| {
                naming.saving = true;
                naming.error = None;
                naming.editor.entity_id()
            });
        cx.notify();
        let (client, session) = (self.client.clone(), self.id.clone());
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { client.set_meta(&session, &change) })
                .await;
            let _ = this.update(cx, |view, cx| {
                let open = view
                    .naming
                    .as_ref()
                    .is_some_and(|n| Some(n.editor.entity_id()) == editor);
                match result {
                    Ok(()) if open => {
                        view.naming = None;
                        view.refocus = Refocus::Box;
                    }
                    Ok(()) => {}
                    Err(err) => {
                        let why = format!("Could not save the {}: {err}", field.noun());
                        if let Some(naming) = view.naming.as_mut().filter(|_| open) {
                            naming.saving = false;
                            naming.error = Some(why.clone());
                        }
                        // the bar has no room for why; the message box does.
                        if field == Field::Title || !open {
                            view.notice = Some(why);
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// The editor of `field`, when it is the one open.
    pub fn naming_of(&self, field: Field) -> Option<&Naming> {
        self.naming.as_ref().filter(|n| n.field == field)
    }

    /// The last crumb: the title, which a click opens for editing, or its
    /// editor.
    pub(super) fn title_crumb(&self, title: String, view: &Entity<Self>) -> AnyElement {
        if let Some(naming) = self
            .naming_of(Field::Title)
            .filter(|n| n.surface == Surface::Bar)
        {
            return div()
                .debug_selector(|| "crumb-naming".into())
                .flex_1()
                .min_w(px(160.))
                .max_w(px(480.))
                .h(px(26.))
                .px_1p5()
                .flex()
                .items_center()
                .overflow_hidden()
                .rounded(px(5.))
                .bg(theme::raised())
                .border_1()
                .border_color(if naming.error.is_some() {
                    theme::danger()
                } else {
                    theme::border()
                })
                .text_color(theme::text())
                .font_weight(ev_gui::FontWeight::MEDIUM)
                .when(naming.saving, |d| d.opacity(0.6))
                .child(naming.editor.clone())
                .into_any_element();
        }
        let view = view.clone();
        clickable(ElementId::Name("crumb-title".into()))
            .debug_selector(|| "crumb-title".into())
            .min_w(px(96.))
            .truncate()
            .px_1()
            .mx(px(-4.))
            .rounded(px(4.))
            .cursor_text()
            .text_color(theme::text())
            .font_weight(ev_gui::FontWeight::MEDIUM)
            .hover(|t| t.bg(theme::hover()))
            .on_click(move |_, _, cx| {
                view.update(cx, |view, cx| {
                    view.start_naming(Field::Title, Surface::Bar, cx);
                });
            })
            .child(title)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::feed::Followed;
    use ev_client::Signal;

    fn meta_event(seq: u64, title: Option<&str>, description: Option<&str>) -> Followed {
        let e = serde_json::from_value(serde_json::json!({
            "seq": seq, "time": "2026-10-19T10:00:00Z", "type": "meta",
            "meta": {"title": title, "description": description, "client": "x"},
        }))
        .unwrap();
        Followed::Signal(Signal::Event(Box::new(e)))
    }

    fn ordinary_draw(cx: &mut ev_gui::VisualTestContext) {
        cx.update(|window, cx| window.draw(cx).clear());
    }

    fn naming_fixture(
        cx: &mut ev_gui::TestAppContext,
    ) -> (Entity<SessionView>, &mut ev_gui::VisualTestContext) {
        cx.update(|cx| cx.bind_keys(crate::editor::bindings()));
        cx.add_window_view(|_, cx| {
            let mut view = crate::session::test_view("test", "test", cx);
            view.replayed = true;
            view.label = Some(ev_client::Label {
                title: "Old selected title".into(),
                description: "Old selected description".into(),
                ..Default::default()
            });
            view
        })
    }

    fn cached_naming_paints_input(cx: &mut ev_gui::TestAppContext, surface: Surface, field: Field) {
        let (view, cx) = naming_fixture(cx);
        cx.simulate_resize(ev_gui::size(px(1200.), px(800.)));
        ordinary_draw(cx);
        let selector = match (surface, field) {
            (Surface::Bar, _) => "crumb-title",
            (Surface::Inspector, Field::Title) => "inspector-title",
            (Surface::Inspector, Field::Description) => "inspector-description",
        };
        let seed = match field {
            Field::Title => "Old selected title",
            Field::Description => "Old selected description",
        };
        let title = cx.debug_bounds(selector).expect("title painted");
        cx.simulate_click(title.center(), ev_gui::Modifiers::default());
        ordinary_draw(cx);
        let editor = view.read_with(cx, |view, _| view.naming.as_ref().unwrap().editor.clone());
        let counts = view.read_with(cx, |view, cx| {
            (
                view.panes.chrome_renders(cx),
                view.panes.transcript_renders(cx),
                view.panes.composer_renders(cx),
            )
        });
        // tracking reads above cannot rescue the editor across these cache hits.
        ordinary_draw(cx);
        ordinary_draw(cx);
        let cached_counts = view.read_with(cx, |view, cx| view.panes.chrome_renders(cx));
        assert_eq!(
            cached_counts, counts.0,
            "both chrome panes reused cached paint"
        );
        for (keys, expected) in [("x", "x"), ("y", "xy"), ("backspace", "x")] {
            cx.simulate_keystrokes(keys);
            ordinary_draw(cx);
            editor.read_with(cx, |editor, _| {
                assert_eq!(editor.text(), expected, "real input advanced model");
                assert_eq!(
                    editor.last_painted_text(),
                    Some((editor.text_revision(), expected.into())),
                    "retained actual paint must follow input on {surface:?}"
                );
            });
            view.read_with(cx, |view, cx| {
                assert_eq!(view.panes.transcript_renders(cx), counts.1);
                assert_eq!(view.panes.composer_renders(cx), counts.2);
                let chrome = view.panes.chrome_renders(cx);
                match surface {
                    Surface::Bar => {
                        assert!(chrome.0 > counts.0.0);
                        assert_eq!(chrome.1, counts.0.1);
                    }
                    Surface::Inspector => {
                        assert_eq!(chrome.0, counts.0.0);
                        assert!(chrome.1 > counts.0.1);
                    }
                }
            });
            ordinary_draw(cx);
            ordinary_draw(cx);
        }
        if field == Field::Description {
            cx.write_to_clipboard(ev_gui::ClipboardItem::new_string(
                "first café line\nsecond β line".into(),
            ));
            cx.simulate_keystrokes("cmd-a cmd-v");
            ordinary_draw(cx);
            editor.read_with(cx, |editor, _| {
                assert_eq!(editor.text(), "first café line\nsecond β line");
                assert_eq!(
                    editor.last_painted_text(),
                    Some((editor.text_revision(), editor.text().into()))
                );
            });
            view.read_with(cx, |view, cx| {
                assert_eq!(view.panes.transcript_renders(cx), counts.1);
                assert_eq!(view.panes.composer_renders(cx), counts.2);
            });
        }
        cx.simulate_keystrokes("escape");
        view.read_with(cx, |view, _| {
            assert!(view.naming.is_none());
            assert_eq!(view.current(field), seed);
        });
        ordinary_draw(cx);
        let title = cx.debug_bounds(selector).unwrap();
        cx.simulate_click(title.center(), ev_gui::Modifiers::default());
        ordinary_draw(cx);
        view.read_with(cx, |view, cx| {
            let editor = view.naming.as_ref().unwrap().editor.read(cx);
            assert_eq!(editor.text(), seed);
            assert_eq!(
                editor.last_painted_text(),
                Some((editor.text_revision(), seed.into()))
            );
        });
        cx.simulate_keystrokes("escape");
    }

    #[ev_gui::test]
    fn cached_bar_naming_paints_real_input(cx: &mut ev_gui::TestAppContext) {
        cached_naming_paints_input(cx, Surface::Bar, Field::Title);
    }

    #[ev_gui::test]
    fn cached_inspector_naming_paints_real_input(cx: &mut ev_gui::TestAppContext) {
        cached_naming_paints_input(cx, Surface::Inspector, Field::Title);
    }

    #[ev_gui::test]
    fn cached_description_naming_paints_real_input(cx: &mut ev_gui::TestAppContext) {
        cached_naming_paints_input(cx, Surface::Inspector, Field::Description);
    }

    #[ev_gui::test]
    fn sidebar_title_opens_its_own_editor(cx: &mut ev_gui::TestAppContext) {
        cx.update(|cx| cx.bind_keys(crate::editor::bindings()));
        let (view, cx) = cx.add_window_view(|_, cx| {
            let mut view = crate::session::test_view("test", "test", cx);
            let batch = crate::session::batch(crate::session::diff_events(1, 1));
            view.apply(batch, cx);
            view.replayed = true;
            view.label = Some(ev_client::Label {
                title: "Auto title".into(),
                ..ev_client::Label::default()
            });
            view
        });
        cx.simulate_resize(ev_gui::size(px(1200.), px(800.)));
        cx.redraw();
        let title = cx.debug_bounds("inspector-title").expect("sidebar title");
        cx.simulate_click(title.center(), ev_gui::Modifiers::default());
        cx.redraw();
        view.update(cx, |v, cx| {
            let naming = v.naming_of(Field::Title).expect("title editor");
            assert_eq!(naming.editor.read(cx).text(), "Auto title");
        });
        assert!(cx.debug_bounds("inspector-naming").is_some());
        assert!(cx.debug_bounds("crumb-naming").is_none());
        cx.simulate_keystrokes("escape");
        view.update(cx, |v, _| {
            assert!(v.naming.is_none());
            assert_eq!(v.title(), "Auto title");
        });
        cx.redraw();
        let title = cx.debug_bounds("crumb-title").expect("top-bar title");
        cx.simulate_click(title.center(), ev_gui::Modifiers::default());
        cx.redraw();
        assert!(cx.debug_bounds("crumb-naming").is_some());
        view.update(cx, |v, _| {
            assert_eq!(v.naming_of(Field::Title).unwrap().surface, Surface::Bar);
        });
        // saving unchanged text closes the editor without changing metadata.
        cx.simulate_keystrokes("enter");
        view.update(cx, |v, _| assert!(v.naming.is_none()));
        view.update(cx, |v, cx| {
            for surface in [Surface::Inspector, Surface::Bar] {
                v.replayed = false;
                v.start_naming(Field::Title, surface, cx);
                assert!(v.naming.is_none());
                let live = serde_json::from_value(serde_json::json!({
                    "type": "live", "time": "2026-10-19T10:00:00Z"
                }))
                .unwrap();
                v.apply(
                    vec![
                        meta_event(
                            v.transcript.state.last_seq + 1,
                            Some("Replayed title"),
                            None,
                        ),
                        Followed::Signal(Signal::Event(Box::new(live))),
                    ],
                    cx,
                );
                let naming = v.naming_of(Field::Title).unwrap();
                assert_eq!(naming.surface, surface);
                assert_eq!(naming.editor.read(cx).text(), "Replayed title");
                v.cancel_naming(cx);
            }
        });
    }

    fn assert_clipboard(cx: &mut ev_gui::VisualTestContext, expected: &str) {
        cx.update(|_, cx| {
            assert_eq!(
                cx.read_from_clipboard()
                    .and_then(|item| item.text())
                    .as_deref(),
                Some(expected)
            );
        });
    }

    /// The journal of a read-only session as the server records it: a
    /// refused write, and a child that inherits the mode.
    #[ev_gui::test]
    fn a_read_only_session_folds_and_shows_its_mode(cx: &mut ev_gui::TestAppContext) {
        let child = ev_protocol::child_id("5e55", "launch");
        let events: Vec<ev_protocol::Event> = [
            serde_json::json!({"type": "session", "session": {"id": "5e55", "cwd": "/w",
                "settings": {"model": "m", "permissions": "read-only"}}}),
            serde_json::json!({"type": "input", "input": {"id": "i", "text": "Review", "mode": "queue"}}),
            serde_json::json!({"type": "turn.start", "turn_start": {"id": "t"}}),
            serde_json::json!({"type": "message", "message": {"role": "user", "text": "Review", "input": "i"}}),
            serde_json::json!({"type": "message", "message": {"role": "assistant", "tool_calls": [
                {"id": "write", "name": "write_file", "arguments": {"path": "a", "content": "x"}}]}}),
            serde_json::json!({"type": "message", "message": {"role": "tool", "tool_call_id": "write",
                "failed": true, "text": "error: this session is read-only"}}),
            serde_json::json!({"type": "message", "message": {"role": "assistant", "tool_calls": [
                {"id": "launch", "name": "subagent", "arguments": {"task": "Review labels"}}]}}),
            serde_json::json!({"type": "delegation", "delegation": {"action": "start", "call": "launch",
                "child": child, "task": "Review labels", "permissions": "read-only", "status": "starting"}}),
            serde_json::json!({"type": "message", "message": {"role": "tool", "tool_call_id": "launch",
                "text": "scheduled"}}),
            serde_json::json!({"type": "message", "message": {"role": "assistant", "text": "Reviewed."}}),
            serde_json::json!({"type": "turn.end", "turn_end": {"id": "t", "status": "done"}}),
        ]
        .into_iter()
        .enumerate()
        .map(|(i, mut v)| {
            v["seq"] = (i as u64 + 1).into();
            v["time"] = "2026-10-19T00:00:00Z".into();
            serde_json::from_value(v).unwrap()
        })
        .collect();
        let count = events.len() as u64;
        let (view, cx) = cx.add_window_view(move |_, cx| {
            let mut panes = crate::layout::Panes::default();
            panes.inspector_open = true;
            panes.inspector = 280.;
            cx.set_global(panes);
            let mut view = crate::session::test_view("test", "5e55", cx);
            view.apply(crate::session::batch(events), cx);
            view
        });
        cx.simulate_resize(ev_gui::size(px(1200.), px(900.)));
        cx.redraw();
        view.read_with(cx, |view, _| {
            let state = &view.transcript.state;
            // every record folded: none was refused for its mode.
            assert_eq!(state.last_seq, count);
            assert_eq!(state.session.settings.permissions, "read-only");
            assert_eq!(state.delegations.len(), 1);
            assert_eq!(state.delegations[0].permissions, "read-only");
            // a refused call is a failed result, never a pending approval.
            assert!(state.approval.is_none());
        });
        let permissions = cx.debug_bounds("session-permissions").unwrap();
        assert!(permissions.size.height > px(0.));
        assert!(permissions.size.width > px(0.));
    }

    #[ev_gui::test]
    fn overview_shows_identity_without_a_details_disclosure(cx: &mut ev_gui::TestAppContext) {
        let id = "6299687de3c2110123456789abcdef0123";
        let path = format!("/work/{}/checkout", "very-long-workspace/".repeat(8));
        let (view, cx) = cx.add_window_view(|_, cx| {
            let mut panes = crate::layout::Panes::default();
            panes.inspector = 220.;
            cx.set_global(panes);
            let (_, rx) = async_channel::unbounded();
            let mut view = SessionView::with_feed(
                "machine-with-a-long-name".into(),
                id.into(),
                crate::bench_client(),
                crate::subagent::Clients::default(),
                rx,
                cx,
            );
            view.transcript.state.session.cwd.clone_from(&path);
            view.transcript.state.session.id = id.into();
            view.transcript.state.session.created = "2026-10-18T10:00:00Z".parse().ok();
            view.transcript.state.session.settings.model = "long-model-setting-".repeat(10);
            view.transcript.state.session.settings.permissions = "full-access".into();
            view.label = Some(ev_client::Label {
                title: "A long session title with useful context ".repeat(6),
                description: "The goal remains below the overview".into(),
                summary: "Summary remains below the goal".into(),
                ..Default::default()
            });
            view.transcript.state.plan = Some(ev_protocol::Plan {
                title: "The plan remains below the summary".into(),
                ..Default::default()
            });
            view.connection =
                super::super::Connection::Lost("A long connection status ".repeat(20));
            view.replayed = true;
            view
        });
        cx.simulate_resize(ev_gui::size(px(1200.), px(1800.)));
        cx.redraw();
        let overview = cx.debug_bounds("inspector-overview").unwrap();
        let mut bottom = overview.top();
        for selector in [
            "inspector-title",
            "session-state",
            "session-workspace",
            "session-settings",
            "session-permissions",
            "session-id",
        ] {
            let row = cx.debug_bounds(selector).unwrap();
            assert!(row.left() >= overview.left() - px(8.), "{selector}");
            assert!(row.right() <= overview.right() + px(8.), "{selector}");
            assert!(row.top() >= bottom, "{selector} overlaps its predecessor");
            bottom = row.bottom();
        }
        let permissions = cx.debug_bounds("session-permissions").unwrap();
        assert!(permissions.size.height > px(0.));
        assert!(permissions.bottom() < px(1800.));
        assert!(cx.debug_bounds("section-Session details").is_none());
        assert!(cx.debug_bounds("section-Title").is_none());
        assert!(cx.debug_bounds("section-Session").is_none());
        for selector in ["inspector-description", "plan-summary", "plan-title"] {
            let row = cx.debug_bounds(selector).unwrap();
            assert!(row.top() >= bottom, "{selector} is out of order");
            bottom = row.bottom();
        }
        let workspace = cx.debug_bounds("session-workspace").unwrap();
        cx.simulate_click(workspace.center(), ev_gui::Modifiers::default());
        assert_clipboard(cx, &path);
        for (pod_path, expected) in [
            ("/home/worker/work", "/home/worker/work"),
            ("", path.as_str()),
        ] {
            view.update(cx, |v, _| {
                v.transcript.state.session.pod = Some(ev_protocol::SessionPod {
                    workspace: pod_path.into(),
                    ..Default::default()
                });
            });
            cx.redraw();
            let workspace = cx.debug_bounds("session-workspace").unwrap();
            cx.simulate_click(workspace.center(), ev_gui::Modifiers::default());
            assert_clipboard(cx, expected);
        }
        view.read_with(cx, |v, _| {
            assert!(v.naming.is_none());
        });
        let bounds = cx.debug_bounds("session-id").unwrap();
        cx.update(|_, cx| {
            cx.write_to_clipboard(ev_gui::ClipboardItem::new_string("unchanged".into()));
        });
        cx.simulate_click(
            ev_gui::point(bounds.left() + px(2.), bounds.top() + px(5.)),
            ev_gui::Modifiers::default(),
        );
        assert_clipboard(cx, "unchanged");
        cx.simulate_click(
            ev_gui::point(bounds.left() + px(8.), bounds.bottom() - px(4.)),
            ev_gui::Modifiers::default(),
        );
        assert_clipboard(cx, "unchanged");
    }

    #[test]
    fn a_person_s_names_win_and_measure_no_row() {
        let mut cx = ev_gui::TestAppContext::single();
        let events = crate::session::diff_events(3, 2);
        let last = events.last().map_or(0, |e| e.seq);
        let view = cx.new(|cx| {
            let mut view = crate::session::test_view("test", "test", cx);
            let batch = crate::session::batch(events);
            view.apply(batch, cx);
            view.replayed = true;
            view.label = Some(ev_client::Label {
                title: "Auto".into(),
                description: "Auto description.".into(),
                ..ev_client::Label::default()
            });
            view
        });
        view.update(&mut cx, |v, cx| {
            assert_eq!(v.title(), "Auto");
            assert_eq!(
                v.description(),
                Some(Described {
                    text: "Auto description.".into(),
                    edited: false
                })
            );
            let rows = v.rows.clone();
            v.apply(
                vec![meta_event(last + 1, Some("Mine"), Some("Mine too."))],
                cx,
            );
            assert_eq!(v.rows, rows, "a rename changes no transcript row");
            assert_eq!(v.title(), "Mine");
            assert!(v.description().is_some_and(|d| d.edited));
            assert_eq!(v.named, v.transcript.state.meta, "the window hears of it");
            // an empty title resets to the label's.
            v.apply(vec![meta_event(last + 2, Some(""), None)], cx);
            assert_eq!(v.title(), "Auto");
            assert!(!v.set_by_person(Field::Title));
            assert!(v.set_by_person(Field::Description));
            // opening and cancelling an editor changes nothing.
            v.start_naming(Field::Description, Surface::Inspector, cx);
            assert!(v.naming_of(Field::Description).is_some());
            v.cancel_naming(cx);
            assert!(v.naming.is_none());
        });
    }
}
