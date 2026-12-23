//! The sidebar's header: where to go, then the list's own line.
//!
//! ```text
//!  (+)  New session                         <- 32 points each
//!  (o)  Assistant               Working
//!  (o)  Assistant   xps                     <- one for each machine
//!  ...  More
//!
//!  Sessions                      =   Q      <- filter and search
//! ```
//!
//! Icons start on the sidebar's text edge ([`side::TEXT`], 16) and every
//! fill (a row's hover, the field's box) one chrome bleed outside it, so the
//! block is padded by [`side::FILL`] and each box pads its own text by the
//! bleed. The filter and the search are icons until they are used: the
//! search takes the whole line while it is open, and a filter in force is
//! named where "Sessions" stood. Menus are floating layers under their
//! trigger (232 wide at most).

use ev_draw::color::Paint;
use ev_ui::{
    Align, Anchor, Edges, Id, Role, Side, Sizing, Style, TextFieldState, TextFieldStyle, Ui,
};

use super::controls::{IconButton, icon_button};
use super::popup::{self, Item, Popup};

/// The widest a filter's menu gets.
const MENU_WIDTH: f32 = 232.0;
/// The tallest a filter's menu gets.
const MENU_HEIGHT: f32 = 400.0;
use crate::icons::{self, Icon, Mark};
use crate::theme::{Styles, height, icon, radius, role, side, slots, space};

/// The menus the header opens.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Menu {
    /// The machine and the project the list keeps.
    Filter,
    /// The "More" menu.
    More,
}

/// What a "More" item leads to.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum More {
    /// "New in directory...".
    Directory,
    /// "Settings...".
    Settings,
    /// "Archive".
    Archives,
}

/// Whether the search field shows.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum Searching {
    #[default]
    Closed,
    /// Open, and not focused yet: its first frame.
    Opening,
    /// Open. An empty field that loses the keyboard closes.
    Open,
}

/// The filters' state.
#[derive(Default)]
pub struct Filters {
    /// The search field.
    pub field: TextFieldState,
    /// The machine chosen, by name.
    pub machine: Option<String>,
    /// The project chosen, by key (the empty key is "Unassigned").
    pub project: Option<String>,
    /// The selected session label.
    pub label: ev_live::LabelFilter,
    /// The names of the projects the window knows, by id and sorted by it,
    /// for the search to match a project's name (`Desk::set_projects`).
    pub names: std::sync::Arc<[(std::sync::Arc<str>, std::sync::Arc<str>)]>,
    /// The menu open.
    pub menu: Option<Menu>,
    /// Open the search and focus its field in the next frame.
    pub focus: bool,
    /// The search field stands in place of the list's name.
    pub searching: Searching,
}

impl Filters {
    /// What the hub's rows follow: the search, the machine, the
    /// project, and the old sidebar's rule that a closed session, and
    /// what it started, is archived and not listed.
    pub fn filter(&self) -> ev_live::Filter {
        ev_live::Filter {
            query: self.field.text().to_owned(),
            machine: self.machine.as_deref().map(Into::into),
            // the empty key is the sessions with no project: the only
            // one the menu lists until projects are built
            project: match self.project.as_deref() {
                None => ev_live::ProjectFilter::Any,
                Some("") => ev_live::ProjectFilter::Unassigned,
                Some(id) => ev_live::ProjectFilter::Id(id.into()),
            },
            label: self.label.clone(),
            hide_closed: true,
            project_names: std::sync::Arc::clone(&self.names),
        }
    }

    /// Whether `sent` is the filter these choices make, compared in place:
    /// a frame whose filter did not change builds none.
    pub fn sends(&self, sent: &ev_live::Filter) -> bool {
        let project = match (self.project.as_deref(), &sent.project) {
            (None, ev_live::ProjectFilter::Any)
            | (Some(""), ev_live::ProjectFilter::Unassigned) => true,
            (Some(id), ev_live::ProjectFilter::Id(sent)) => !id.is_empty() && **sent == *id,
            _ => false,
        };
        sent.query == self.field.text()
            && sent.machine.as_deref() == self.machine.as_deref()
            && project
            && sent.label == self.label
            && sent.hide_closed
            && sent.project_names == self.names
    }
}

/// Whether two filters select the same sessions as the reader chose
/// them: the search, the machine, the project and the rule on closed
/// sessions. The project names they carry are the catalog's labels, not
/// a choice, so a rename or a new name for the same selection is the same
/// selection.
pub fn same_selection(a: &ev_live::Filter, b: &ev_live::Filter) -> bool {
    a.query == b.query
        && a.machine == b.machine
        && a.project == b.project
        && a.label == b.label
        && a.hide_closed == b.hide_closed
}

/// What the reader did in the header in a frame.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Out {
    /// The query, the machine or the project changed.
    pub changed: bool,
    /// "New session".
    pub new: bool,
    /// The assistant clicked, by its place in the rows given.
    pub assistant: Option<usize>,
    /// The search field was put away with the keyboard in it.
    pub closed: bool,
    /// An item of the "More" menu.
    pub more: Option<More>,
    /// "Machine page" of the machine filter: the page of the machine
    /// chosen.
    pub machine_page: Option<String>,
}

/// A choice of a filter menu: the key it sets and what it says.
pub type Choice = (String, String);

/// The machines and projects the menus list.
pub struct Choices<'a> {
    /// `(name, label)` of each machine.
    pub machines: &'a [Choice],
    /// `(key, label)` of each project.
    pub projects: &'a [Choice],
    /// Labels from the unfiltered directory.
    pub labels: &'a [ev_protocol::session_labels::Label],
}

/// An assistant's row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Assistant {
    pub machine: std::sync::Arc<str>,
    /// Its name: "Assistant", or what a person called it.
    pub title: std::sync::Arc<str>,
    /// What it asks of the reader, and the ink.
    pub state: Option<(&'static str, u8)>,
    /// It said something the reader has not seen.
    pub unread: bool,
    /// Its tab is the one on screen.
    pub active: bool,
}

impl Assistant {
    /// What a screen reader says for the row.
    pub fn spoken(&self) -> String {
        let state = self.state.map_or("", |state| state.0);
        let new = if self.unread { "New result" } else { "" };
        [&self.title, &self.machine, state, new]
            .into_iter()
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join(", ")
    }
}

const ITEMS: [(More, &str); 3] = [
    (More::Directory, "New in directory\u{2026}"),
    (More::Archives, "Archive"),
    (More::Settings, "Settings\u{2026}"),
];

/// The label of the chosen key, or `all`.
fn label_of<'a>(choices: &'a [Choice], chosen: Option<&'a String>, all: &'a str) -> &'a str {
    chosen.map_or(all, |key| {
        choices
            .iter()
            .find(|(k, _)| k == key)
            .map_or(key.as_str(), |(_, label)| label.as_str())
    })
}

/// Declares the block. `window` is the window's size, which bounds the
/// menus.
pub fn header(
    ui: &mut Ui,
    styles: &Styles,
    filters: &mut Filters,
    choices: &Choices,
    assistants: &[(Assistant, String)],
    marks: &mut Vec<Mark>,
    window: (f32, f32),
) -> Out {
    let mut out = Out::default();
    let block = Style::column()
        .size(Sizing::GROW, Sizing::FIT)
        .padding(Edges {
            left: side::FILL,
            right: side::FILL,
            top: 0.0,
            bottom: space::S4,
        })
        // between two rows' fills, as between the sessions' cards
        .gap(space::S2);
    ui.container(Id::new("filters"), &block, |ui| {
        let new = Row::new("New session", Icon::SquarePen);
        out.new = row(ui, styles, marks, Id::new("new"), &new);
        // one machine needs no name; with more, each row says whose it is
        let named = assistants.len() > 1;
        for (at, (assistant, spoken)) in assistants.iter().enumerate() {
            let look = Row {
                aside: if named { &assistant.machine } else { "" },
                state: assistant.state,
                strong: assistant.unread,
                on: assistant.active,
                spoken,
                ..Row::new(&assistant.title, Icon::Assistant)
            };
            if row(
                ui,
                styles,
                marks,
                Id::new("assistant").with(at as u64),
                &look,
            ) {
                out.assistant = Some(at);
            }
        }
        let open = filters.menu == Some(Menu::More);
        let more = Row {
            hovered: open,
            ..Row::new("More", Icon::Ellipsis)
        };
        if row(ui, styles, marks, trigger_id(Menu::More), &more) {
            filters.menu = if open { None } else { Some(Menu::More) };
        }
        menu(ui, styles, filters, choices, &mut out, window, Menu::More);
        ui.spacer(Sizing::GROW, Sizing::Fixed(space::S12 - space::S2));
        list_line(ui, styles, filters, choices, marks, &mut out, window);
    });
    out
}

/// How one of the rows over the list looks.
struct Row<'a> {
    label: &'a str,
    /// What a screen reader says.
    spoken: &'a str,
    icon: Icon,
    /// A quiet word after the label.
    aside: &'a str,
    /// A word at the right, and its ink.
    state: Option<(&'static str, u8)>,
    strong: bool,
    /// It is what the window shows.
    on: bool,
    /// Its menu is open: it looks as under the pointer.
    hovered: bool,
}

impl<'a> Row<'a> {
    fn new(label: &'a str, icon: Icon) -> Self {
        Self {
            label,
            spoken: label,
            icon,
            aside: "",
            state: None,
            strong: false,
            on: false,
            hovered: false,
        }
    }
}

/// One row: an icon on the text edge, the label, and what stands at its
/// right. Returns whether it was clicked.
fn row(ui: &mut Ui, styles: &Styles, marks: &mut Vec<Mark>, id: Id, look: &Row) -> bool {
    let mut style = Style::row()
        .size(Sizing::GROW, Sizing::Fixed(height::LIST - space::S2))
        .padding(Edges::xy(side::TEXT - side::FILL, 0.0))
        .gap(space::S8)
        .radius(radius::CONTROL)
        .align(Align::Start, Align::Center);
    if look.on || look.hovered {
        style = style.fill(Paint::indexed(if look.on {
            slots::SELECTED
        } else {
            ev_ui::slot::HOVER
        }));
    }
    ui.clickable(id, Role::Button, look.spoken, &style, |ui, _| {
        icons::declare(
            ui,
            marks,
            Id::new("icon"),
            look.icon,
            icon::ROW,
            role::TEXT_2,
        );
        let text = if look.strong {
            &styles.ui_medium
        } else {
            &styles.ui
        };
        // a long name is cut here, so that the state word keeps its room
        let name = Style::row()
            .size(Sizing::GROW, Sizing::FIT)
            .gap(space::S8)
            .align(Align::Start, Align::Center);
        ui.container(Id::new("name"), &name, |ui| {
            ui.label_truncated(Id::new("label"), look.label, text);
            if !look.aside.is_empty() {
                ui.label_truncated(Id::new("aside"), look.aside, &styles.row_meta);
            }
        });
        if let Some((word, ink)) = look.state {
            let style = styles.row_meta.with_paint(Paint::indexed(ink));
            ui.label(Id::new("state"), word, &style, false);
        }
    })
    .clicked()
}

/// The list's own line: its name, or the filter in force, with the filter
/// and the search at its right; the search field while it is open.
fn list_line(
    ui: &mut Ui,
    styles: &Styles,
    filters: &mut Filters,
    choices: &Choices,
    marks: &mut Vec<Mark>,
    out: &mut Out,
    window: (f32, f32),
) {
    if filters.focus && filters.searching == Searching::Closed {
        filters.searching = Searching::Opening;
    }
    if filters.searching != Searching::Closed || !filters.field.is_empty() {
        search(ui, styles, filters, marks, out);
        return;
    }
    let line = Style::row()
        .size(Sizing::GROW, Sizing::Fixed(height::CONTROL))
        .padding(Edges {
            left: side::TEXT - side::FILL,
            right: 0.0,
            top: 0.0,
            bottom: 0.0,
        })
        .align(Align::Start, Align::Center);
    ui.container(Id::new("list-line"), &line, |ui| {
        let kept = filters.project.is_some()
            || filters.machine.is_some()
            || filters.label != ev_live::LabelFilter::Any;
        let name = Style::row()
            .size(Sizing::GROW, Sizing::FIT)
            .gap(space::S8)
            .align(Align::Start, Align::Center);
        ui.container(Id::new("name"), &name, |ui| {
            if !kept {
                ui.label_truncated(Id::new("l"), "Sessions", &styles.label);
            }
            // a filter in force stands where the name was
            if filters.project.is_some() {
                let project = label_of(choices.projects, filters.project.as_ref(), "");
                ui.label_truncated(Id::new("project"), project, &styles.label);
            }
            if filters.machine.is_some() {
                let machine = label_of(choices.machines, filters.machine.as_ref(), "");
                ui.label_truncated(Id::new("machine"), machine, &styles.label);
            }
            let label = match &filters.label {
                ev_live::LabelFilter::Any => None,
                ev_live::LabelFilter::Unlabeled => Some("Unlabeled"),
                ev_live::LabelFilter::Id(id) => Some(
                    choices
                        .labels
                        .iter()
                        .find(|label| label.id == **id)
                        .map_or(id.as_ref(), |label| label.name.as_str()),
                ),
            };
            if let Some(label) = label {
                ui.label_truncated(Id::new("label"), label, &styles.label);
            }
        });
        let open = filters.menu == Some(Menu::Filter);
        if icon_button(
            ui,
            marks,
            trigger_id(Menu::Filter),
            "Filter sessions",
            Icon::ListFilter,
            IconButton::CONTROL.on(open || kept),
        ) {
            filters.menu = if open { None } else { Some(Menu::Filter) };
        }
        menu(ui, styles, filters, choices, out, window, Menu::Filter);
        if icon_button(
            ui,
            marks,
            Id::new("open-search"),
            "Search sessions",
            Icon::Search,
            IconButton::CONTROL,
        ) {
            filters.focus = true;
            ui.request_frame();
        }
    });
}

fn trigger_id(menu: Menu) -> Id {
    match menu {
        Menu::Filter => Id::new("trigger-filter"),
        Menu::More => Id::new("trigger-more"),
    }
}

/// The search field, with its magnifier and a button that clears it: a
/// control-tall box on the window's tone, the field's resting edge
/// stepping to its focused edge while it has the keyboard, the magnifier
/// on the text edge.
fn search(
    ui: &mut Ui,
    styles: &Styles,
    filters: &mut Filters,
    marks: &mut Vec<Mark>,
    out: &mut Out,
) {
    let background = ui.theme().background;
    let field_id = Id::within(ui.scoped(Id::new("search")), Id::new("search-field"));
    let focused = ui.focused() == Some(field_id);
    if focused {
        filters.searching = Searching::Open;
    } else if filters.searching == Searching::Open && !filters.focus && filters.field.is_empty() {
        // left with nothing typed: the list has its name again
        filters.searching = Searching::Closed;
        ui.request_frame();
    }
    let (width, edge) = if focused {
        (super::controls::FOCUS_EDGE, role::TEXT_2)
    } else {
        (super::controls::EDGE, role::LINE_STRONG)
    };
    let box_style = Style::row()
        .size(Sizing::GROW, Sizing::Fixed(height::CONTROL))
        .fill(background)
        .border(width, Paint::indexed(edge))
        // the clear button is a 20-point square, 4 from the box's edges
        .padding(Edges {
            left: side::TEXT - side::FILL,
            right: (height::CONTROL - height::INLINE) / 2.0,
            top: 0.0,
            bottom: 0.0,
        })
        .gap(space::S8)
        .radius(radius::CONTROL)
        .align(Align::Start, Align::Center);
    ui.container(Id::new("search"), &box_style, |ui| {
        icons::declare(
            ui,
            marks,
            Id::new("magnifier"),
            Icon::Search,
            icon::ROW,
            role::TEXT_3,
        );
        if std::mem::take(&mut filters.focus) {
            ui.focus(Id::new("search-field"));
        }
        let mut style = TextFieldStyle::from_theme(ui.theme()).single_line();
        style.text = styles.ui;
        // the placeholder says what the field is for: the second ink
        style.placeholder = styles.ui.with_paint(Paint::indexed(role::TEXT_2));
        style.padding = Edges::all(0.0);
        style.fill = None;
        style.border = None;
        style.focus_border = None;
        style.radius = 0.0;
        let field = ui.text_field(
            Id::new("search-field"),
            &mut filters.field,
            "Search sessions",
            &style,
        );
        if field.changed {
            out.changed = true;
        }
        let mut close = false;
        if field.escaped {
            close = filters.field.is_empty();
            if !close {
                filters.field.clear();
                out.changed = true;
            }
        }
        if icon_button(
            ui,
            marks,
            Id::new("clear"),
            "Close search",
            Icon::X,
            IconButton::INLINE,
        ) {
            out.changed |= !filters.field.is_empty();
            filters.field.clear();
            close = true;
        }
        if close {
            filters.searching = Searching::Closed;
            out.closed = true;
            ui.request_frame();
        }
    });
}

/// The open menu, a floating layer under its trigger. It is declared right
/// after the trigger, in the trigger's scope, which is where the float
/// finds the node it hangs from.
fn menu(
    ui: &mut Ui,
    styles: &Styles,
    filters: &mut Filters,
    choices: &Choices,
    out: &mut Out,
    window: (f32, f32),
    kind: Menu,
) {
    if filters.menu != Some(kind) {
        return;
    }
    let trigger = trigger_id(kind);
    if ui.pressed_outside(trigger) {
        filters.menu = None;
        return;
    }
    // within the window, a side's inset from its edges
    let width = (window.0 - 2.0 * side::TEXT).clamp(1.0, MENU_WIDTH);
    let height = (window.1 - 2.0 * side::TEXT).clamp(1.0, MENU_HEIGHT);
    let panel = Popup::MENU
        .panel()
        .size(Sizing::Fixed(width), Sizing::fit(0.0, height));
    let at = Anchor::Node {
        id: trigger,
        side: Side::Below,
        // the filter's trigger is by the sidebar's right edge
        align: if kind == Menu::Filter {
            Align::End
        } else {
            Align::Start
        },
        offset: ev_draw::geom::Point::new(0.0, space::S4),
    };
    let mut chosen: Option<Pick> = None;
    ui.floating(
        Id::new("menu").with(kind as u64),
        at,
        &panel,
        |ui| match kind {
            Menu::Filter => ui.scroll(
                Id::new("filter-scroll"),
                &Style::column().size(Sizing::GROW, Sizing::fit(0.0, height)),
                |ui| {
                    Popup::MENU.section(ui, styles, Id::new("machines"), "Machine");
                    if item(ui, styles, 0, "All machines", filters.machine.is_none()) {
                        chosen = Some(Pick::Machine(None));
                    }
                    for (at, (key, label)) in choices.machines.iter().enumerate() {
                        let on = filters.machine.as_ref() == Some(key);
                        if item(ui, styles, at as u64 + 1, label, on) {
                            chosen = Some(Pick::Machine(Some(key.clone())));
                        }
                    }
                    Popup::MENU.rule(ui, Id::new("rule"));
                    Popup::MENU.section(ui, styles, Id::new("projects"), "Project");
                    // after every machine's place
                    let first = choices.machines.len() as u64 + 1;
                    if item(ui, styles, first, "All projects", filters.project.is_none()) {
                        chosen = Some(Pick::Project(None));
                    }
                    for (at, (key, label)) in choices.projects.iter().enumerate() {
                        let on = filters.project.as_ref() == Some(key);
                        if item(ui, styles, first + at as u64 + 1, label, on) {
                            chosen = Some(Pick::Project(Some(key.clone())));
                        }
                    }
                    Popup::MENU.rule(ui, Id::new("label-rule"));
                    Popup::MENU.section(ui, styles, Id::new("labels"), "Label");
                    let labels_first = first + choices.projects.len() as u64 + 1;
                    if item(
                        ui,
                        styles,
                        labels_first,
                        "Any label",
                        filters.label == ev_live::LabelFilter::Any,
                    ) {
                        chosen = Some(Pick::Label(ev_live::LabelFilter::Any));
                    }
                    if item(
                        ui,
                        styles,
                        labels_first + 1,
                        "Unlabeled",
                        filters.label == ev_live::LabelFilter::Unlabeled,
                    ) {
                        chosen = Some(Pick::Label(ev_live::LabelFilter::Unlabeled));
                    }
                    for (at, label) in choices.labels.iter().enumerate() {
                        // the filter's own id type would copy it each frame.
                        let on = matches!(&filters.label,
                            ev_live::LabelFilter::Id(id) if **id == *label.id);
                        if item(ui, styles, labels_first + 2 + at as u64, &label.name, on) {
                            let id = label.id.as_str().into();
                            chosen = Some(Pick::Label(ev_live::LabelFilter::Id(id)));
                        }
                    }
                    // the page of the machine the list is filtered to: an
                    // action, ruled off from the choices
                    let last = labels_first + 2 + choices.labels.len() as u64;
                    if let Some(machine) = &filters.machine {
                        Popup::MENU.rule(ui, Id::new("pages"));
                        if item(ui, styles, last, "Machine page", false) {
                            chosen = Some(Pick::Page(machine.clone()));
                        }
                    }
                },
            ),
            Menu::More => {
                for (at, (what, label)) in ITEMS.iter().enumerate() {
                    if item(ui, styles, at as u64, label, false) {
                        chosen = Some(Pick::More(*what));
                    }
                }
            }
        },
    );
    match chosen {
        Some(Pick::Machine(machine)) => {
            filters.machine = machine;
            out.changed = true;
        }
        Some(Pick::Project(project)) => {
            filters.project = project;
            out.changed = true;
        }
        Some(Pick::Label(label)) => {
            filters.label = label;
            out.changed = true;
        }
        Some(Pick::More(what)) => out.more = Some(what),
        Some(Pick::Page(machine)) => out.machine_page = Some(machine),
        None => return,
    }
    filters.menu = None;
}

enum Pick {
    Machine(Option<String>),
    Project(Option<String>),
    Label(ev_live::LabelFilter),
    More(More),
    Page(String),
}

/// One item of a menu: the popup's row, a check on the chosen one.
fn item(ui: &mut Ui, styles: &Styles, at: u64, label: &str, chosen: bool) -> bool {
    let row = Item {
        checked: chosen,
        ..Item::new(label)
    };
    popup::item(ui, styles, &Popup::MENU, Id::new("item").with(at), row)
}

#[cfg(test)]
mod tests {
    use super::Filters;

    #[test]
    fn label_filter_preserves_other_choices() {
        let mut filters = Filters::default();
        filters.field.set_text("query");
        filters.machine = Some("machine".into());
        filters.project = Some("project".into());
        for label in [
            ev_live::LabelFilter::Any,
            ev_live::LabelFilter::Unlabeled,
            ev_live::LabelFilter::Id("label".into()),
        ] {
            filters.label = label.clone();
            let sent = filters.filter();
            assert_eq!(sent.label, label);
            assert_eq!(sent.query, "query");
            assert_eq!(sent.machine.as_deref(), Some("machine"));
            assert_eq!(sent.project, ev_live::ProjectFilter::Id("project".into()));
            assert!(filters.sends(&sent));
        }
    }

    #[test]
    fn the_sent_filter_is_compared_as_the_built_one_is() {
        let choices = |query: &str, machine: Option<&str>, project: Option<&str>| {
            let mut filters = Filters::default();
            filters.field.set_text(query);
            filters.machine = machine.map(str::to_owned);
            filters.project = project.map(str::to_owned);
            filters
        };
        let all: Vec<Filters> = ["", "fix"]
            .into_iter()
            .flat_map(|query| {
                [None, Some("alpha")].into_iter().flat_map(move |machine| {
                    [None, Some(""), Some("ev")]
                        .into_iter()
                        .map(move |project| choices(query, machine, project))
                })
            })
            .collect();
        for (a, filters) in all.iter().enumerate() {
            for (b, other) in all.iter().enumerate() {
                assert_eq!(
                    filters.sends(&other.filter()),
                    filters.filter() == other.filter(),
                    "choices {a} against the filter of {b}"
                );
            }
        }
    }
}
