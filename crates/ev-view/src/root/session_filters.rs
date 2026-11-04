//! Presentation-only controls for the unified session sidebar.

use std::cell::Cell;
use std::rc::Rc;

use ev_gui::{
    AnyElement, Bounds, Context, Entity, EventEmitter, FocusHandle, Focusable, FontWeight, Pixels,
    Render, Subscription, Window, anchored, deferred, div, point, prelude::*, px,
};

use crate::editor::Editor;
use crate::icons::{self, Icon};
use crate::theme;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Event {
    Query(String),
    Machine(Option<String>),
    Project(Option<String>),
    New,
    Directory,
    Projects,
    Settings,
    Connect,
    Archive,
    ArchiveProject(String),
    ShowMachine(String),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum MenuKind {
    Machine,
    Project,
    More,
}

impl MenuKind {
    fn index(self) -> usize {
        match self {
            Self::Machine => 0,
            Self::Project => 1,
            Self::More => 2,
        }
    }
}

struct MenuRow {
    id: String,
    label: String,
    event: Event,
    selected: bool,
    focus: FocusHandle,
}

struct Menu {
    kind: MenuKind,
    rows: Vec<MenuRow>,
    scroll: ev_gui::ScrollHandle,
}

type TriggerBounds = Rc<Cell<Option<Bounds<Pixels>>>>;

pub(super) struct Controls {
    search: Entity<Editor>,
    query: String,
    machine: Option<String>,
    project: Option<String>,
    machines: Vec<(String, String)>,
    projects: Vec<(String, String)>,
    new: FocusHandle,
    clear: FocusHandle,
    triggers: [FocusHandle; 3],
    bounds: [TriggerBounds; 3],
    menu: Option<Menu>,
    return_focus: Option<FocusHandle>,
    _search: Subscription,
}

impl EventEmitter<Event> for Controls {}

impl Focusable for Controls {
    fn focus_handle(&self, cx: &ev_gui::App) -> FocusHandle {
        self.search.focus_handle(cx)
    }
}

impl Controls {
    #[cfg(test)]
    pub(super) fn project_choices(&self) -> &[(String, String)] {
        &self.projects
    }

    pub(super) fn new(cx: &mut Context<Self>) -> Self {
        let search = cx.new(|cx| {
            let mut editor = Editor::new("Search sessions", cx).single_line();
            editor.set_tab_stop(true);
            editor
        });
        let subscription = cx.observe(&search, |this: &mut Self, search, cx| {
            let query = search.read(cx).text();
            // editor notifications also include caret and focus changes.
            if query != this.query {
                query.clone_into(&mut this.query);
                cx.emit(Event::Query(this.query.clone()));
                cx.notify();
            }
        });
        Self {
            search,
            query: String::new(),
            machine: None,
            project: None,
            machines: Vec::new(),
            projects: Vec::new(),
            new: cx.focus_handle().tab_stop(true),
            clear: cx.focus_handle().tab_stop(true),
            triggers: std::array::from_fn(|_| cx.focus_handle().tab_stop(true)),
            bounds: std::array::from_fn(|_| Rc::new(Cell::new(None))),
            menu: None,
            return_focus: None,
            _search: subscription,
        }
    }

    pub(super) fn set_choices(
        &mut self,
        machines: Vec<(String, String)>,
        projects: Vec<(String, String)>,
        cx: &mut Context<Self>,
    ) {
        if self.machines == machines && self.projects == projects {
            return;
        }
        self.machines = machines;
        self.projects = projects;
        // a held menu click must not select a replaced choice at the same position.
        self.dismiss_for_refresh();
        cx.notify();
    }

    pub(super) fn set_filters(
        &mut self,
        query: &str,
        machine: Option<String>,
        project: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let changed = self.query != query || self.machine != machine || self.project != project;
        if !changed {
            return;
        }
        if self.query != query {
            // update the comparison before the editor's deferred notification.
            query.clone_into(&mut self.query);
            self.search
                .update(cx, |editor, cx| editor.set_text(query, cx));
        }
        self.machine = machine;
        self.project = project;
        self.dismiss_for_refresh();
        cx.notify();
    }

    fn dismiss_for_refresh(&mut self) {
        if let Some(menu) = self.menu.take() {
            self.return_focus = Some(self.triggers[menu.kind.index()].clone());
        }
    }

    fn toggle_menu(&mut self, kind: MenuKind, window: &mut Window, cx: &mut Context<Self>) {
        if self.menu.as_ref().is_some_and(|menu| menu.kind == kind) {
            self.close_menu(true, window, cx);
            return;
        }
        let mut choices = match kind {
            MenuKind::Machine => vec![("all".into(), "All machines".into(), Event::Machine(None))],
            MenuKind::Project => vec![("all".into(), "All projects".into(), Event::Project(None))],
            MenuKind::More => vec![
                (
                    "directory".into(),
                    "New in directory…".into(),
                    Event::Directory,
                ),
                (
                    "projects".into(),
                    "Manage projects…".into(),
                    Event::Projects,
                ),
                ("settings".into(), "Settings…".into(), Event::Settings),
                ("connect".into(), "Connect machine…".into(), Event::Connect),
                ("archive".into(), "Archives…".into(), Event::Archive),
            ],
        };
        if kind == MenuKind::More
            && let Some(id) = self
                .project
                .as_deref()
                .and_then(|key| key.strip_prefix(super::listing::PROJECT_PREFIX))
        {
            choices.push((
                "archive-project".into(),
                "Archive selected project…".into(),
                Event::ArchiveProject(id.to_owned()),
            ));
        }
        let catalog = match kind {
            MenuKind::Machine | MenuKind::More => &self.machines,
            MenuKind::Project => &self.projects,
        };
        choices.extend(catalog.iter().map(|(key, label)| match kind {
            MenuKind::Machine => (
                format!("machine/{key}"),
                label.clone(),
                Event::Machine(Some(key.clone())),
            ),
            MenuKind::Project => (
                format!("project/{key}"),
                label.clone(),
                Event::Project(Some(key.clone())),
            ),
            MenuKind::More => (
                format!("details/{key}"),
                format!("Machine: {label}"),
                Event::ShowMachine(key.clone()),
            ),
        }));
        let rows: Vec<_> = choices
            .into_iter()
            .map(|(id, label, event)| {
                let selected = match &event {
                    Event::Machine(key) => key == &self.machine,
                    Event::Project(key) => key == &self.project,
                    _ => false,
                };
                MenuRow {
                    id,
                    label,
                    event,
                    selected,
                    focus: cx.focus_handle().tab_stop(true),
                }
            })
            .collect();
        window.focus(&rows[0].focus);
        self.menu = Some(Menu {
            kind,
            rows,
            scroll: ev_gui::ScrollHandle::new(),
        });
        cx.notify();
    }

    fn close_menu(&mut self, restore: bool, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(menu) = self.menu.take() {
            if restore {
                window.focus(&self.triggers[menu.kind.index()]);
            }
            cx.notify();
        }
    }

    fn choose(&mut self, event: Event, window: &mut Window, cx: &mut Context<Self>) {
        match &event {
            Event::Machine(machine) => self.machine.clone_from(machine),
            Event::Project(project) => self.project.clone_from(project),
            _ => {}
        }
        self.close_menu(true, window, cx);
        cx.emit(event);
        cx.notify();
    }

    fn key(&mut self, event: &ev_gui::KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key = event.keystroke.key.as_str();
        let modifiers = event.keystroke.modifiers;
        if key == "escape" && self.menu.is_some() {
            self.close_menu(true, window, cx);
            cx.stop_propagation();
        } else if key == "tab" && !modifiers.platform && !modifiers.control && !modifiers.alt {
            if let Some(menu) = &self.menu {
                let current = menu
                    .rows
                    .iter()
                    .position(|row| row.focus.is_focused(window))
                    .unwrap_or(0);
                let next = if modifiers.shift {
                    (current + menu.rows.len() - 1) % menu.rows.len()
                } else {
                    (current + 1) % menu.rows.len()
                };
                window.focus(&menu.rows[next].focus);
                menu.scroll.scroll_to_item(next);
                cx.notify();
            } else if modifiers.shift {
                window.focus_prev();
            } else {
                window.focus_next();
            }
            cx.stop_propagation();
        } else if matches!(key, "up" | "down")
            && !modifiers.modified()
            && let Some(menu) = &self.menu
        {
            let current = menu
                .rows
                .iter()
                .position(|row| row.focus.is_focused(window))
                .unwrap_or(0);
            let next = if key == "up" {
                (current + menu.rows.len() - 1) % menu.rows.len()
            } else {
                (current + 1) % menu.rows.len()
            };
            window.focus(&menu.rows[next].focus);
            menu.scroll.scroll_to_item(next);
            cx.notify();
            cx.stop_propagation();
        }
        // native focusable-div clicks handle Enter/Space on release, not key-down.
    }

    fn trigger(
        &self,
        kind: MenuKind,
        id: &'static str,
        label: String,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let bounds = self.bounds[kind.index()].clone();
        let active = self.menu.as_ref().is_some_and(|menu| menu.kind == kind);
        control(id, &self.triggers[kind.index()])
            .relative()
            .min_w_0()
            .when(kind != MenuKind::More, ev_gui::Styled::flex_1)
            .when(kind == MenuKind::More, |row| row.flex_none().w(px(38.)))
            .h(px(24.))
            .px_1p5()
            .gap_1()
            .bg(if active {
                theme::selected()
            } else {
                theme::panel()
            })
            .child(
                ev_gui::canvas(move |rect, _, _| bounds.set(Some(rect)), |_, (), _, _| {})
                    .absolute()
                    .size_full(),
            )
            .on_click(
                cx.listener(move |this, event: &ev_gui::ClickEvent, window, cx| {
                    if event.standard_click() {
                        cx.stop_propagation();
                        this.toggle_menu(kind, window, cx);
                    }
                }),
            )
            .when(kind == MenuKind::More, |row| row.child("More"))
            .when(kind != MenuKind::More, |row| {
                row.child(div().flex_1().min_w_0().truncate().child(label))
                    .child(icons::icon(Icon::ChevronDown, 10., theme::faint()))
            })
            .into_any_element()
    }

    fn menu(&self, window: &Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let menu = self.menu.as_ref()?;
        let bounds = self.bounds[menu.kind.index()].clone();
        let at = bounds.get()?.bottom_left() + point(px(0.), px(4.));
        let width = (f32::from(window.viewport_size().width) - 16.).clamp(1., 232.);
        let height = (f32::from(window.viewport_size().height) - 16.).clamp(1., 288.);
        let panel = div()
            .id("session-filters-menu")
            .debug_selector(|| "session-filters-menu".into())
            .occlude()
            .w(px(width))
            .max_h(px(height))
            .py_1()
            .overflow_y_scroll()
            .track_scroll(&menu.scroll)
            .rounded(px(7.))
            .bg(theme::raised())
            .border_1()
            .border_color(theme::border())
            .shadow_md()
            .on_mouse_down_out(cx.listener(
                move |this, event: &ev_gui::MouseDownEvent, window, cx| {
                    // the trigger owns its toggle, including a second click to close.
                    if !bounds
                        .get()
                        .is_some_and(|rect| rect.contains(&event.position))
                    {
                        this.close_menu(false, window, cx);
                    }
                },
            ))
            .children(menu.rows.iter().map(|row| {
                let event = row.event.clone();
                let id = format!("session-filter-choice/{}", row.id);
                control(&id, &row.focus)
                    .mx_1()
                    .px_2()
                    .h(px(27.))
                    .gap_2()
                    .when(row.selected, |row| row.bg(theme::selected()))
                    .child(div().flex_1().min_w_0().truncate().child(row.label.clone()))
                    .children(
                        row.selected
                            .then(|| icons::icon(Icon::Check, 12., theme::accent())),
                    )
                    .on_click(
                        cx.listener(move |this, click: &ev_gui::ClickEvent, window, cx| {
                            if click.standard_click() {
                                cx.stop_propagation();
                                this.choose(event.clone(), window, cx);
                            }
                        }),
                    )
            }));
        Some(
            deferred(
                anchored()
                    .position(at)
                    .snap_to_window_with_margin(px(8.))
                    .child(panel),
            )
            .with_priority(2)
            .into_any_element(),
        )
    }
}

fn control(id: &str, focus: &FocusHandle) -> ev_gui::Stateful<ev_gui::Div> {
    let selector = id.to_owned();
    div()
        .id(ev_gui::ElementId::Name(id.to_owned().into()))
        .debug_selector(move || selector.clone())
        .track_focus(focus)
        .tab_index(0)
        .cursor_pointer()
        .flex()
        .items_center()
        .rounded(px(5.))
        .hover(|row| row.bg(theme::hover()))
        .focus(|row| row.bg(theme::selected()))
}

fn selected_label(choices: &[(String, String)], selected: Option<&String>, all: &str) -> String {
    selected.map_or_else(
        || all.to_owned(),
        |key| {
            choices
                .iter()
                .find(|(choice, _)| choice == key)
                .map_or_else(|| key.clone(), |(_, label)| label.clone())
        },
    )
}

impl Controls {
    fn search_field(&self, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .debug_selector(|| "session-filters-search".into())
            .flex()
            .items_center()
            .min_w_0()
            .h(px(28.))
            .px_2()
            .gap_1p5()
            .rounded(px(5.))
            .bg(theme::ground())
            .border_1()
            .border_color(theme::border())
            .child(icons::icon(Icon::Search, 12., theme::faint()))
            .child(
                div()
                    .debug_selector(|| "session-filters-search-viewport".into())
                    .flex_1()
                    .min_w_0()
                    .h(px(18.))
                    .overflow_hidden()
                    .child(self.search.clone()),
            )
            .children((!self.query.is_empty()).then(|| {
                control("session-filters-clear", &self.clear)
                    .flex_none()
                    .size(px(18.))
                    .justify_center()
                    .child(icons::icon(Icon::X, 11., theme::muted()))
                    .on_click(cx.listener(|this, event: &ev_gui::ClickEvent, window, cx| {
                        if event.standard_click() {
                            this.query.clear();
                            this.search.update(cx, |editor, cx| editor.set_text("", cx));
                            window.focus(&this.search.focus_handle(cx));
                            cx.emit(Event::Query(String::new()));
                            cx.notify();
                        }
                    }))
            }))
    }
}

impl Render for Controls {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(focus) = self.return_focus.take() {
            window.focus(&focus);
        }
        div()
            .id("session-filters")
            .debug_selector(|| "session-filters".into())
            .w_full()
            .min_w_0()
            .flex_none()
            .flex()
            .flex_col()
            .gap_2()
            .p_2()
            .font_family(theme::SANS)
            .text_size(px(12.))
            .text_color(theme::text())
            .bg(theme::panel())
            .capture_key_down(cx.listener(Self::key))
            .capture_action(|_: &crate::editor::Complete, window, cx| {
                window.focus_next();
                cx.stop_propagation();
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .child(
                        div()
                            .debug_selector(|| "session-filters-title".into())
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(14.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("Sessions"),
                    )
                    .child(
                        control("session-filters-new", &self.new)
                            .flex_none()
                            .h(px(24.))
                            .px_2()
                            .gap_1()
                            .text_color(theme::accent())
                            .child(icons::icon(Icon::Plus, 12., theme::accent()))
                            .child("New")
                            .on_click(cx.listener(|_, event: &ev_gui::ClickEvent, _, cx| {
                                if event.standard_click() {
                                    cx.emit(Event::New);
                                }
                            })),
                    )
                    .child(self.trigger(MenuKind::More, "session-filters-more", String::new(), cx)),
            )
            .child(self.search_field(cx))
            .child(
                div()
                    .debug_selector(|| "session-filters-chips".into())
                    .flex()
                    .gap_1p5()
                    .min_w_0()
                    .child(self.trigger(
                        MenuKind::Machine,
                        "session-filters-machine",
                        selected_label(&self.machines, self.machine.as_ref(), "All machines"),
                        cx,
                    ))
                    .child(self.trigger(
                        MenuKind::Project,
                        "session-filters-project",
                        selected_label(&self.projects, self.project.as_ref(), "All projects"),
                        cx,
                    )),
            )
            .children(self.menu(window, cx))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    type Events = Rc<RefCell<Vec<Event>>>;

    fn observe(
        view: &Entity<Controls>,
        cx: &mut ev_gui::VisualTestContext,
    ) -> (Events, Subscription) {
        let events = Rc::new(RefCell::new(Vec::new()));
        let output = events.clone();
        let subscription = cx.update(|_, cx| {
            cx.subscribe(view, move |_, event, _| {
                output.borrow_mut().push(event.clone());
            })
        });
        (events, subscription)
    }

    fn choices(view: &Entity<Controls>, cx: &mut ev_gui::VisualTestContext) {
        view.update(cx, |view, cx| {
            view.set_choices(
                vec![("machine-key".into(), "Office Mac".into())],
                vec![("project-key".into(), "Viewer".into())],
                cx,
            );
        });
    }

    fn draw(cx: &mut ev_gui::VisualTestContext) {
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear());
    }

    fn click(cx: &mut ev_gui::VisualTestContext, selector: &'static str) {
        draw(cx);
        let bounds = cx
            .debug_bounds(selector)
            .unwrap_or_else(|| panic!("missing {selector}"));
        cx.simulate_click(bounds.center(), ev_gui::Modifiers::default());
        draw(cx);
    }

    fn release(cx: &mut ev_gui::VisualTestContext, key: &str) {
        cx.simulate_event(ev_gui::KeyUpEvent {
            keystroke: ev_gui::Keystroke::parse(key).unwrap(),
        });
        draw(cx);
    }

    #[ev_gui::test]
    fn setters_are_silent_and_search_edits_and_clear_emit_exact_values(
        cx: &mut ev_gui::TestAppContext,
    ) {
        let (view, cx) = cx.add_window_view(|_, cx| Controls::new(cx));
        cx.update(|_, cx| cx.bind_keys(crate::editor::bindings()));
        let (events, _subscription) = observe(&view, cx);
        choices(&view, cx);
        view.update(cx, |view, cx| {
            view.set_filters(
                "seed",
                Some("machine-key".into()),
                Some("project-key".into()),
                cx,
            );
        });
        draw(cx);
        assert!(events.borrow().is_empty());
        view.read_with(cx, |view, cx| {
            assert_eq!(view.search.read(cx).text(), "seed");
            assert_eq!(
                selected_label(&view.machines, view.machine.as_ref(), "All machines"),
                "Office Mac"
            );
            assert_eq!(
                selected_label(&view.projects, view.project.as_ref(), "All projects"),
                "Viewer"
            );
        });
        click(cx, "session-filters-search");
        cx.update(|window, cx| {
            window.focus(&view.focus_handle(cx));
        });
        cx.simulate_input(" query");
        draw(cx);
        let mut expected: Vec<_> = [
            "seed ",
            "seed q",
            "seed qu",
            "seed que",
            "seed quer",
            "seed query",
        ]
        .into_iter()
        .map(|query| Event::Query(query.into()))
        .collect();
        assert_eq!(*events.borrow(), expected);
        cx.simulate_keystrokes("left right");
        draw(cx);
        assert_eq!(
            *events.borrow(),
            expected,
            "caret-only notifications are not queries"
        );
        click(cx, "session-filters-clear");
        expected.push(Event::Query(String::new()));
        assert_eq!(*events.borrow(), expected);
        view.read_with(cx, |view, cx| {
            assert_eq!(view.search.read(cx).text(), "");
            assert_eq!(view.machine.as_deref(), Some("machine-key"));
            assert_eq!(view.project.as_deref(), Some("project-key"));
        });
    }

    #[ev_gui::test]
    fn filter_menus_select_keys_and_clear_independently(cx: &mut ev_gui::TestAppContext) {
        let (view, cx) = cx.add_window_view(|_, cx| Controls::new(cx));
        let (events, _subscription) = observe(&view, cx);
        choices(&view, cx);
        click(cx, "session-filters-machine");
        assert!(
            events.borrow().is_empty(),
            "opening choices has no action or filtering side effects"
        );
        click(cx, "session-filter-choice/machine/machine-key");
        click(cx, "session-filters-project");
        click(cx, "session-filter-choice/project/project-key");
        view.read_with(cx, |view, _| {
            assert_eq!(view.machine.as_deref(), Some("machine-key"));
            assert_eq!(view.project.as_deref(), Some("project-key"));
        });
        click(cx, "session-filters-machine");
        click(cx, "session-filter-choice/all");
        view.read_with(cx, |view, _| {
            assert_eq!(view.machine, None);
            assert_eq!(view.project.as_deref(), Some("project-key"));
        });
        click(cx, "session-filters-project");
        click(cx, "session-filter-choice/all");
        assert_eq!(
            *events.borrow(),
            [
                Event::Machine(Some("machine-key".into())),
                Event::Project(Some("project-key".into())),
                Event::Machine(None),
                Event::Project(None),
            ]
        );
    }

    #[ev_gui::test]
    fn more_menu_only_emits_intents_and_closes_on_escape_outside_and_toggle(
        cx: &mut ev_gui::TestAppContext,
    ) {
        let (view, cx) = cx.add_window_view(|_, cx| Controls::new(cx));
        let (events, _subscription) = observe(&view, cx);
        choices(&view, cx);
        click(cx, "session-filters-more");
        assert!(events.borrow().is_empty());
        cx.simulate_keystrokes("escape");
        draw(cx);
        view.read_with(cx, |view, _| assert!(view.menu.is_none()));
        click(cx, "session-filters-more");
        click(cx, "session-filters-more");
        view.read_with(cx, |view, _| assert!(view.menu.is_none()));
        click(cx, "session-filters-more");
        let outside = point(px(600.), px(500.));
        cx.simulate_click(outside, ev_gui::Modifiers::default());
        draw(cx);
        view.read_with(cx, |view, _| assert!(view.menu.is_none()));
        assert!(events.borrow().is_empty());
        for (choice, expected) in [
            ("session-filter-choice/directory", Event::Directory),
            ("session-filter-choice/projects", Event::Projects),
            ("session-filter-choice/settings", Event::Settings),
            ("session-filter-choice/connect", Event::Connect),
            ("session-filter-choice/archive", Event::Archive),
            (
                "session-filter-choice/details/machine-key",
                Event::ShowMachine("machine-key".into()),
            ),
        ] {
            let before = events.borrow().len();
            click(cx, "session-filters-more");
            assert_eq!(events.borrow().len(), before);
            click(cx, choice);
            assert_eq!(events.borrow().len(), before + 1);
            assert_eq!(events.borrow().last(), Some(&expected));
        }
        click(cx, "session-filters-new");
        assert_eq!(events.borrow().last(), Some(&Event::New));
    }

    #[ev_gui::test]
    fn compact_bounds_and_scrolling_menus_fit_narrow_default_and_wide(
        cx: &mut ev_gui::TestAppContext,
    ) {
        let (view, cx) = cx.add_window_view(|_, cx| Controls::new(cx));
        view.update(cx, |view, cx| {
            view.set_choices(
                (0..80)
                    .map(|i| {
                        (
                            format!("m{i}"),
                            format!("Machine {i} with a very long label"),
                        )
                    })
                    .collect(),
                vec![(
                    "p".into(),
                    "A project with a very long descriptive label".into(),
                )],
                cx,
            );
            view.set_filters(
                "A long single line search query that must not grow the header",
                Some("m0".into()),
                Some("p".into()),
                cx,
            );
        });
        for width in [200., 272., 480.] {
            cx.simulate_resize(ev_gui::size(px(width), px(600.)));
            draw(cx);
            let header = cx.debug_bounds("session-filters").unwrap();
            assert_eq!(header.size.width, px(width));
            assert!(header.size.height <= px(112.), "compact header: {header:?}");
            let selectors = [
                "session-filters-title",
                "session-filters-new",
                "session-filters-more",
                "session-filters-search",
                "session-filters-machine",
                "session-filters-project",
            ];
            for selector in selectors {
                let bounds = cx.debug_bounds(selector).unwrap();
                assert!(
                    bounds.size.width > px(0.)
                        && bounds.left() >= header.left()
                        && bounds.right() <= header.right(),
                    "{width}: {selector}: {bounds:?}"
                );
            }
            let machine = cx.debug_bounds("session-filters-machine").unwrap();
            let project = cx.debug_bounds("session-filters-project").unwrap();
            assert!(machine.right() < project.left());
            assert_eq!(machine.top(), project.top());
            let search = cx.debug_bounds("session-filters-search").unwrap();
            assert_eq!(search.size.height, px(28.));
            let viewport = cx.debug_bounds("session-filters-search-viewport").unwrap();
            assert_eq!(viewport.size.height, px(18.));
            assert!(viewport.top() >= search.top() && viewport.bottom() <= search.bottom());
            assert!(search.bottom() < machine.top());
            click(cx, "session-filters-machine");
            let menu = cx.debug_bounds("session-filters-menu").unwrap();
            assert!(menu.size.height <= px(288.));
            assert!(
                menu.left() >= px(0.) && menu.right() <= px(width),
                "{width}: {menu:?}"
            );
            view.read_with(cx, |view, _| {
                assert_eq!(view.menu.as_ref().unwrap().rows.len(), 81);
            });
            cx.simulate_keystrokes("up");
            draw(cx);
            let last = cx
                .debug_bounds("session-filter-choice/machine/m79")
                .unwrap();
            assert!(
                last.top() >= menu.top() && last.bottom() <= menu.bottom(),
                "keyboard focus must scroll the last choice into view: {last:?} within {menu:?}"
            );
            cx.simulate_keystrokes("escape");
            draw(cx);
        }
    }

    #[ev_gui::test]
    fn catalog_refresh_dismisses_held_menu_choices_without_emitting(
        cx: &mut ev_gui::TestAppContext,
    ) {
        let (view, cx) = cx.add_window_view(|_, cx| Controls::new(cx));
        let (events, _subscription) = observe(&view, cx);
        choices(&view, cx);
        click(cx, "session-filters-machine");
        let at = cx
            .debug_bounds("session-filter-choice/machine/machine-key")
            .unwrap()
            .center();
        cx.simulate_mouse_down(at, ev_gui::MouseButton::Left, ev_gui::Modifiers::default());
        view.update(cx, |view, cx| {
            view.set_choices(
                vec![("replacement".into(), "Replacement".into())],
                Vec::new(),
                cx,
            );
        });
        draw(cx);
        cx.simulate_mouse_up(at, ev_gui::MouseButton::Left, ev_gui::Modifiers::default());
        draw(cx);
        assert!(events.borrow().is_empty());
        view.read_with(cx, |view, _| {
            assert!(view.menu.is_none());
            assert!(view.machine.is_none());
        });
    }

    #[ev_gui::test]
    fn keyboard_clicks_wait_for_release_and_tab_escapes_editor_bindings(
        cx: &mut ev_gui::TestAppContext,
    ) {
        let (view, cx) = cx.add_window_view(|_, cx| Controls::new(cx));
        cx.update(|_, cx| cx.bind_keys(crate::editor::bindings()));
        let (events, _subscription) = observe(&view, cx);
        choices(&view, cx);
        click(cx, "session-filters-new");
        events.borrow_mut().clear();
        cx.update(|window, cx| {
            view.read_with(cx, |view, _| {
                assert!(
                    view.new.is_focused(window),
                    "mouse-down must preserve automatic focus"
                );
            });
        });
        for key in ["enter", "space"] {
            cx.simulate_keystrokes(key);
            assert!(
                events.borrow().is_empty(),
                "{key} key-down must not activate"
            );
            release(cx, key);
            assert_eq!(*events.borrow(), [Event::New]);
            events.borrow_mut().clear();
        }
        cx.simulate_keystrokes("tab");
        cx.update(|window, cx| {
            view.read_with(cx, |view, _| assert!(view.triggers[2].is_focused(window)));
        });
        cx.simulate_keystrokes("enter");
        view.read_with(cx, |view, _| assert!(view.menu.is_none()));
        release(cx, "enter");
        view.read_with(cx, |view, _| assert!(view.menu.is_some()));
        cx.simulate_keystrokes("down space");
        assert!(events.borrow().is_empty());
        release(cx, "space");
        assert_eq!(*events.borrow(), [Event::Projects]);
        cx.simulate_keystrokes("tab");
        cx.update(|window, cx| {
            view.read_with(cx, |view, cx| {
                assert!(view.search.focus_handle(cx).is_focused(window));
            });
        });
        cx.simulate_keystrokes("tab");
        cx.update(|window, cx| {
            view.read_with(cx, |view, _| assert!(view.triggers[0].is_focused(window)));
        });
        cx.simulate_keystrokes("space");
        release(cx, "space");
        cx.simulate_keystrokes("down enter");
        release(cx, "enter");
        assert_eq!(
            events.borrow().last(),
            Some(&Event::Machine(Some("machine-key".into())))
        );
    }
}
