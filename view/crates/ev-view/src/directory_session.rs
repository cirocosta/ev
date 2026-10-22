//! An explicit executing machine and directory, without project provisioning.
use crate::{
    cards::button,
    editor::{Editor, EditorEvent},
    project_manager::{Place, faint, page},
    projects, routines, theme,
};
use ev_client::{Client, Create};
use gpui::{
    App, AppContext as _, Context, Div, Entity, EventEmitter, IntoElement, ParentElement, Render,
    Styled, Window, div, prelude::*, px,
};

const NO_SERVER: &str = "No ev server is reachable";

#[derive(Clone)]
pub struct Submit {
    pub machine: String,
    pub client: Client,
    pub create: Create,
}

pub struct DirectorySession {
    places: Vec<Place>,
    selected: Option<usize>,
    path: Entity<Editor>,
    error: Option<String>,
    /// The path the error was about; another one clears it.
    errant: String,
    /// The path field takes the focus at the next frame.
    focus: bool,
    _edits: [gpui::Subscription; 2],
}
impl EventEmitter<Submit> for DirectorySession {}

/// Esc: leave the form; its draft stays.
pub struct Back;
impl EventEmitter<Back> for DirectorySession {}

/// Checks a directory path the way the form can: lexically, since the
/// directory may be on another machine. A leading ~ is that machine's
/// home, which its server resolves.
pub(crate) fn check_path(path: &str) -> Result<(), String> {
    let home = path == "~" || path.starts_with("~/");
    if path.trim().is_empty() || !(home || std::path::Path::new(path).is_absolute()) {
        return Err("Enter an absolute path, or one under ~, on the selected machine.".into());
    }
    Ok(())
}

fn request(path: &str) -> Result<Create, String> {
    check_path(path)?;
    Ok(Create {
        id: ev_client::new_input_id(),
        cwd: path.into(),
        ..Create::default()
    })
}

impl DirectorySession {
    pub fn new(places: Vec<Place>, cx: &mut Context<Self>) -> Self {
        let selected = places
            .iter()
            .position(|p| p.local)
            .or_else(|| (!places.is_empty()).then_some(0));
        let path = cx.new(|cx| Editor::new("~/work/repo or an absolute path", cx).single_line());
        // a corrected path clears the old complaint as soon as it changes.
        let edits = cx.observe(&path, |this: &mut Self, path, cx| {
            if this.error.is_some() && path.read(cx).text() != this.errant {
                this.error = None;
                cx.notify();
            }
        });
        // Enter and Cmd-Enter start the session; Esc leaves the form.
        let keys = cx.subscribe(
            &path,
            |this: &mut Self, _, event: &EditorEvent, cx| match event {
                EditorEvent::Send | EditorEvent::Queue => this.submit(cx),
                EditorEvent::Interrupt => cx.emit(Back),
                _ => {}
            },
        );
        Self {
            places,
            selected,
            path,
            error: None,
            errant: String::new(),
            focus: true,
            _edits: [edits, keys],
        }
    }

    /// Puts the cursor in the path field at the next frame.
    pub fn focus_path(&mut self, cx: &mut Context<Self>) {
        self.focus = true;
        cx.notify();
    }

    #[cfg(test)]
    pub(crate) fn write_path(&self, text: &str, cx: &mut Context<Self>) {
        self.path.update(cx, |e, cx| e.set_text(text, cx));
    }

    pub fn refresh_places(&mut self, places: Vec<Place>, cx: &mut Context<Self>) {
        self.selected = self
            .selected
            .and_then(|index| self.places.get(index))
            .and_then(|selected| {
                places
                    .iter()
                    .position(|place| place.machine == selected.machine)
            });
        self.places = places;
        // background discovery must not erase a path validation error.
        cx.notify();
    }

    pub fn has_draft(&self, cx: &App) -> bool {
        !self.path.read(cx).text().is_empty()
    }

    fn submit(&mut self, cx: &mut Context<Self>) {
        self.start(request(self.path.read(cx).text()), cx);
    }

    fn general(&mut self, cx: &mut Context<Self>) {
        self.start(
            Ok(Create {
                id: ev_client::new_input_id(),
                general: true,
                ..Create::default()
            }),
            cx,
        );
    }

    fn start(&mut self, request: Result<Create, String>, cx: &mut Context<Self>) {
        let Some(place) = self.selected.and_then(|index| self.places.get(index)) else {
            self.error = Some(if self.places.is_empty() {
                NO_SERVER.into()
            } else {
                "Select an executing machine.".into()
            });
            cx.notify();
            return;
        };
        match request {
            Ok(create) => {
                let submit = Submit {
                    machine: place.machine.clone(),
                    client: place.client.clone(),
                    create,
                };
                self.cancel(cx);
                cx.emit(submit);
            }
            Err(error) => {
                self.error = Some(error);
                self.errant = self.path.read(cx).text().to_string();
                cx.notify();
            }
        }
    }

    fn cancel(&mut self, cx: &mut Context<Self>) {
        self.path.update(cx, |e, cx| e.set_text("", cx));
        self.error = None;
        cx.notify();
    }
}

impl Render for DirectorySession {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if std::mem::take(&mut self.focus) && !self.places.is_empty() {
            window.focus(&gpui::Focusable::focus_handle(self.path.read(cx), cx));
        }
        let body = div()
            .w_full()
            .max_w(px(theme::MEASURE))
            .flex()
            .flex_col()
            .gap_8()
            .text_sm()
            .text_color(theme::text());
        let bars = ["directory-bar", "directory-page"];
        if self.places.is_empty() {
            return page(
                bars,
                "New directory session",
                body.child(
                    div()
                        .debug_selector(|| "directory-unavailable".into())
                        .flex()
                        .flex_col()
                        .gap_2()
                        .child(projects::note(NO_SERVER))
                        .child(faint("Run ev serve on the machine where you want to work. This window discovers reachable servers automatically.")),
                ),
                cx,
            );
        }
        let machine = div()
            .flex()
            .flex_col()
            .gap_4()
            .child(projects::heading("Machine", String::new()))
            .child(self.machines(cx))
            .child(faint(
                "The session runs there, with that server's model and permission defaults.",
            ));
        let general = div().flex().flex_col().gap_4()
            .child(projects::heading("Without a project", String::new()))
            .child(faint("Each chat gets its own persistent folder on the selected machine. No setup needed."))
            .child(div().flex().child(button("start-general", true)
                .debug_selector(|| "start-general".into())
                .child("Start without a project")
                .on_click(cx.listener(|this, _, _, cx| this.general(cx)))));
        let mut directory = div()
            .debug_selector(|| "directory-path".into())
            .flex()
            .flex_col()
            .gap_4()
            .child(projects::heading(
                "Or use an existing directory",
                String::new(),
            ))
            .child(
                routines::field("Directory", routines::input(&self.path, 32.)).child(faint(
                    "An existing directory on the selected machine: an absolute path, or \
                     one under ~. No Git workspace or project setup; sessions share its files.",
                )),
            );
        if let Some(error) = &self.error {
            directory = directory.child(
                div()
                    .debug_selector(|| "directory-error".into())
                    .text_color(theme::danger())
                    .child(error.clone()),
            );
        }
        let actions = div()
            .flex()
            .items_center()
            .gap_2()
            .child(
                button("start-directory", false)
                    .child("Start in directory")
                    .on_click(cx.listener(|this, _, _, cx| this.submit(cx))),
            )
            .child(
                button("cancel-directory", false)
                    .child("Clear")
                    .on_click(cx.listener(|this, _, _, cx| this.cancel(cx))),
            );
        page(
            bars,
            "New session",
            body.child(machine)
                .child(general)
                .child(directory.child(actions)),
            cx,
        )
    }
}

impl DirectorySession {
    fn machines(&self, cx: &mut Context<Self>) -> Div {
        div()
            .flex()
            .flex_wrap()
            .gap_1p5()
            .children(self.places.iter().enumerate().map(|(index, place)| {
                let label = if place.local {
                    format!("{} (this Mac)", place.machine)
                } else {
                    place.machine.clone()
                };
                routines::chip(
                    format!("directory-machine/{index}"),
                    &label,
                    self.selected == Some(index),
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.selected = Some(index);
                    this.error = None;
                    cx.notify();
                }))
            }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn home_paths_are_sent_unexpanded_to_the_selected_server() {
        for path in ["~", "~/work", "~/remote work"] {
            assert_eq!(request(path).unwrap().cwd, path);
        }
    }

    #[test]
    fn directory_path_must_be_nonempty_and_absolute() {
        for path in ["", "   ", "relative", "~work", "./~/x"] {
            assert!(request(path).is_err(), "{path:?}");
        }
    }

    #[test]
    fn remote_directory_is_only_checked_lexically_and_uses_server_defaults() {
        let create = request("/not/on/this/viewer/../remote work").unwrap();
        assert_eq!(create.cwd, "/not/on/this/viewer/../remote work");
        assert_ne!(create.id, "");
        let json = serde_json::to_value(create).unwrap();
        assert!(json.get("env").is_none());
        assert!(json.get("model").is_none());
        assert!(json.get("provider").is_none());
    }
}

#[cfg(test)]
mod form_tests {
    use super::*;
    use gpui::TestAppContext;

    fn place(machine: &str, endpoint: &str) -> Place {
        Place {
            machine: machine.into(),
            client: Client::new(ev_client::Endpoint::Socket(endpoint.into()), "test"),
            local: false,
        }
    }

    #[gpui::test]
    fn keyboard_fills_and_submits_the_form(cx: &mut TestAppContext) {
        let (form, cx) =
            cx.add_window_view(|_, cx| DirectorySession::new(vec![place("mac", "/s")], cx));
        let events = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        cx.update(|_, cx| {
            let seen = events.clone();
            cx.subscribe(&form, move |_, submit: &Submit, _| {
                seen.borrow_mut().push(submit.create.cwd.clone());
            })
            .detach();
            let seen = events.clone();
            cx.subscribe(&form, move |_, _: &Back, _| {
                seen.borrow_mut().push("back".into());
            })
            .detach();
        });
        cx.update(|_, cx| cx.bind_keys(crate::editor::bindings()));
        cx.run_until_parked();
        // the field has the focus: typing lands in it.
        cx.simulate_input("relative");
        cx.simulate_keystrokes("enter");
        form.read_with(cx, |form, _| assert!(form.error.is_some()));
        cx.update(|_, cx| form.update(cx, |form, cx| form.write_path("~/work", cx)));
        form.read_with(cx, |form, _| {
            assert!(form.error.is_none(), "an edit clears it");
        });
        cx.simulate_keystrokes("enter");
        cx.simulate_keystrokes("escape");
        assert_eq!(*events.borrow(), ["~/work", "back"]);
    }

    #[test]
    fn directory_refresh_discovers_machines_without_losing_path() {
        let mut cx = TestAppContext::single();
        let form = cx.new(|cx| DirectorySession::new(Vec::new(), cx));
        form.update(&mut cx, |form, cx| {
            form.write_path("/remote/draft", cx);
            form.refresh_places(vec![place("remote", "/new")], cx);
            assert_eq!(form.path.read(cx).text(), "/remote/draft");
            assert_eq!(form.places.len(), 1);
            assert!(form.selected.is_none());
            form.submit(cx);
            assert_eq!(form.error.as_deref(), Some("Select an executing machine."));
            form.selected = Some(0);
            form.submit(cx);
            assert!(form.error.is_none());
            assert!(!form.has_draft(cx));
        });
    }

    #[test]
    fn directory_refresh_removed_selection_requires_explicit_choice() {
        let mut cx = TestAppContext::single();
        let form = cx.new(|cx| DirectorySession::new(vec![place("old", "/old")], cx));
        form.update(&mut cx, |form, cx| {
            form.write_path("/old/draft", cx);
            form.refresh_places(vec![place("other", "/other")], cx);
            assert!(form.selected.is_none());
            form.submit(cx);
            assert_eq!(form.error.as_deref(), Some("Select an executing machine."));
            assert_eq!(form.path.read(cx).text(), "/old/draft");
        });
    }

    #[test]
    fn directory_refresh_preserves_identity_and_updates_endpoint() {
        let mut cx = TestAppContext::single();
        let form = cx.new(|cx| {
            DirectorySession::new(
                vec![place("selected", "/old"), place("other", "/other")],
                cx,
            )
        });
        form.update(&mut cx, |form, cx| {
            form.write_path("/selected/draft", cx);
            form.refresh_places(
                vec![place("other", "/other"), place("selected", "/new")],
                cx,
            );
            assert_eq!(form.selected, Some(1));
            assert!(format!("{:?}", form.places[1].client).contains("/new"));
            assert_eq!(form.path.read(cx).text(), "/selected/draft");
        });
    }

    #[gpui::test]
    fn choosing_remote_emits_its_explicit_client_and_clears_the_draft(cx: &mut TestAppContext) {
        let places = [true, false]
            .into_iter()
            .map(|local| Place {
                machine: if local { "local" } else { "remote" }.into(),
                client: Client::new(
                    ev_client::Endpoint::Socket(if local { "/local" } else { "/remote" }.into()),
                    "test",
                ),
                local,
            })
            .collect();
        let (form, cx) = cx.add_window_view(|_, cx| DirectorySession::new(places, cx));
        let events = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let captured = events.clone();
        cx.update(|_, cx| {
            cx.subscribe(&form, move |_, event: &Submit, _| {
                captured.borrow_mut().push(event.clone());
            })
            .detach();
        });
        form.update(cx, |form, cx| {
            assert_eq!(form.selected, Some(0));
            form.selected = Some(1);
            form.write_path("/only/on/remote", cx);
            form.submit(cx);
            assert!(!form.has_draft(cx));
        });
        cx.run_until_parked();
        let events = events.borrow();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].machine, "remote");
        assert_eq!(events[0].create.cwd, "/only/on/remote");
        assert!(format!("{:?}", events[0].client).contains("/remote"));
    }

    #[gpui::test]
    fn general_button_uses_the_selected_machine_without_a_path(cx: &mut TestAppContext) {
        let (form, cx) = cx.add_window_view(|_, cx| {
            DirectorySession::new(
                vec![place("local", "/local"), place("remote", "/remote")],
                cx,
            )
        });
        let events = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let captured = events.clone();
        cx.update(|_, cx| {
            cx.subscribe(&form, move |_, event: &Submit, _| {
                captured.borrow_mut().push(event.clone());
            })
            .detach();
            form.update(cx, |form, cx| {
                form.selected = Some(1);
                form.write_path("not a valid path", cx);
            });
        });
        cx.run_until_parked();
        let button = cx.debug_bounds("start-general").unwrap();
        cx.simulate_click(button.center(), gpui::Modifiers::default());
        cx.run_until_parked();
        let events = events.borrow();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].machine, "remote");
        assert!(format!("{:?}", events[0].client).contains("/remote"));
        assert!(events[0].create.general);
        assert_eq!(events[0].create.cwd, "");
        assert_eq!(events[0].create.id.len(), 32);
    }

    #[test]
    fn general_requires_a_selected_machine_even_after_refresh() {
        let mut cx = TestAppContext::single();
        let form = cx.new(|cx| DirectorySession::new(vec![place("old", "/old")], cx));
        form.update(&mut cx, |form, cx| {
            form.refresh_places(vec![place("other", "/other")], cx);
            form.general(cx);
            assert_eq!(form.error.as_deref(), Some("Select an executing machine."));
        });
    }

    #[gpui::test]
    fn enter_submits_the_directory_field_once(cx: &mut TestAppContext) {
        use gpui::Focusable as _;
        cx.update(|cx| cx.bind_keys(crate::editor::bindings()));
        let (form, cx) =
            cx.add_window_view(|_, cx| DirectorySession::new(vec![place("remote", "/remote")], cx));
        let events = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let captured = events.clone();
        cx.update(|window, cx| {
            cx.subscribe(&form, move |_, event: &Submit, _| {
                captured.borrow_mut().push(event.clone());
            })
            .detach();
            form.read(cx).path.read(cx).focus_handle(cx).focus(window);
        });
        cx.simulate_input("/only/on/remote");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(events.borrow().len(), 1);
        assert_eq!(events.borrow()[0].create.cwd, "/only/on/remote");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(events.borrow().len(), 1);
    }

    #[test]
    fn missing_machine_and_invalid_path_are_visible_errors() {
        let mut cx = TestAppContext::single();
        let form = cx.new(|cx| DirectorySession::new(Vec::new(), cx));
        form.update(&mut cx, |form, cx| {
            form.submit(cx);
            assert_eq!(form.error.as_deref(), Some(NO_SERVER));
            form.places.push(Place {
                machine: "remote".into(),
                client: ev_client::Client::new(
                    ev_client::Endpoint::Socket("/absent".into()),
                    "test",
                ),
                local: false,
            });
            form.selected = Some(0);
            for path in ["", "relative"] {
                form.path.update(cx, |e, cx| e.set_text(path, cx));
                form.submit(cx);
                assert_eq!(
                    form.error.as_deref(),
                    Some("Enter an absolute path, or one under ~, on the selected machine.")
                );
            }
            form.path.update(cx, |e, cx| e.set_text("/remote", cx));
            assert!(form.has_draft(cx));
            form.cancel(cx);
            assert!(!form.has_draft(cx));
        });
    }
}
